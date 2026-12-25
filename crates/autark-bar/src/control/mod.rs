//! The Control Center: one status icon in the bar that opens a panel with the things one reaches for most. Wi-Fi,
//! Bluetooth, Do Not Disturb, Dark mode, VPN and airplane mode as tiles; Display and Sound as sliders; and the music
//! that plays. The bar has no icons of its own for Wi-Fi and sound: the panel has pages for them, one a Wi-Fi network
//! picker (from the row under the tiles) and one for the output to use (from the arrow at the Sound slider), each with
//! a way back.
//!
//! Wi-Fi, sound and the music come from the sources the bar already watches. What is new (Bluetooth, Focus, the
//! screen's brightness) is read when the panel opens, and Bluetooth is watched only until it closes; a closed panel
//! has no timer, no signal match and no read. The one timer is the 60 ms one-shot that spaces out a drag. VPN and
//! airplane mode also show in the bar, so each is followed for as long as the bar runs.

mod airplane;
mod bluetooth;
mod display;
mod focus;
mod state;
mod strip;
mod tile;
mod vpn;

pub use vpn::lock as vpn_lock;
#[cfg(test)]
pub use vpn::sample_prompt as sample_vpn_prompt;

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use autark_common::audio::{self, Snapshot};
use autark_common::backlight::Backlight;
use autark_common::motion;
use autark_common::theme;
use gtk::glib;
use gtk::prelude::*;

use self::bluetooth::{Bluetooth, Reading};
use self::tile::TileView;
use crate::island::pages::tiles::Throttle;
use crate::menu;
use crate::mpris;
use crate::shared::Shared;
use crate::{speak, volume, wifi};

/// After the listener moves a slider, PipeWire's own report of the level is set aside for this long, so the knob does
/// not jump back under the pointer.
const QUIET: Duration = Duration::from_millis(500);

/// The pages of the panel's stack: the tiles and sliders, the Wi-Fi networks and the sound outputs.
const MAIN: &str = "main";
const NETWORKS: &str = "wifi";
const OUTPUTS: &str = "sound";

thread_local!(static SESSION: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) });

async fn session() -> zbus::Result<zbus::Connection> {
    if let Some(connection) = SESSION.with(|cached| cached.borrow().clone()) {
        return Ok(connection);
    }
    let connection = zbus::Connection::session().await?;
    SESSION.with(|cached| *cached.borrow_mut() = Some(connection.clone()));
    Ok(connection)
}

/// The plane the bar shows while airplane mode is on.
pub fn airplane_glyph() -> gtk::Image {
    airplane::glyph(airplane::hub().as_ref())
}

/// The bar's Control Center icon, with the panel it opens.
pub fn view(wifi: &wifi::Source, volume: &Shared<Snapshot>) -> gtk::MenuButton {
    let panel = Panel::new(wifi, volume);
    let button = menu::button(&glyph(), &panel.stack, &["icon"]);
    button.set_tooltip_text(Some("Control Center"));
    speak::name(&button, "Control Center");
    if let Some(popover) = button.popover() {
        popover.add_css_class("control-center");
        popover.connect_show({
            let panel = panel.clone();
            move |_| panel.set_open(true)
        });
        panel.vpn.set_menu(&button);
        popover.connect_hide(move |_| {
            panel.set_open(false);
            panel.stack.set_height_request(-1);
            // It opens on the tiles again.
            panel.stack.set_visible_child_name(MAIN);
        });
    }
    button
}

/// Makes the pages of `stack` slide over [`motion::STANDARD`], towards the side the page lies on, at one height.
///
/// A page of another height would resize the popup (and so reposition the `xdg_popup`) for the whole slide, or at its
/// first frame with the old page cut off. So the stack keeps the taller of the two heights until the slide is done,
/// and then lets go: two resizes in all, as the Island's move has. With motion off GTK changes the page in one frame
/// (it follows `gtk-enable-animations`, which `theme::install` sets from `reduce_motion`), and nothing is held. GTK
/// eases a slide on its own curve, not [`motion::EASE_CSS`]: its transition has no other.
fn slide(stack: &gtk::Stack) {
    stack.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
    stack.set_transition_duration(motion::millis(motion::STANDARD));
    stack.connect_transition_running_notify(|stack| {
        if !stack.is_transition_running() {
            stack.set_height_request(-1);
            return;
        }
        let Some(page) = stack.visible_child() else {
            return;
        };
        let (_, natural, _, _) = page.measure(gtk::Orientation::Vertical, stack.width());
        stack.set_height_request(stack.height().max(natural));
    });
}

/// Two sliders: a line each with a knob on it, at different places.
fn glyph() -> gtk::DrawingArea {
    let icon = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .valign(gtk::Align::Center)
        .build();
    icon.set_draw_func(|area, cr, width, height| {
        let scale = f64::from(width.min(height)) / 24.0;
        cr.scale(scale, scale);
        cr.set_source_color(&area.color());
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        for (y, knob) in [(8.0, 15.0), (16.0, 9.0)] {
            cr.move_to(3.0, y);
            cr.line_to(21.0, y);
            let _ = cr.stroke();
            cr.arc(knob, y, 3.0, 0.0, 2.0 * PI);
            let _ = cr.fill_preserve();
            let _ = cr.stroke();
        }
    });
    icon
}

/// A full-width row that leads to another page of the panel.
fn link(text: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .build();
    content.append(&name);
    content.append(&gtk::Image::from_icon_name("lucide-chevron-right-symbolic"));
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("control-link");
    button
}

/// A slider that sends the latest value of a drag at most every 60 ms, and follows the system the rest of the time.
struct Level {
    scale: gtk::Scale,
    syncing: Cell<bool>,
    throttle: Rc<Throttle>,
    touched: Cell<Option<Instant>>,
}

impl Level {
    /// `apply` is given the position, 0 to 1.
    fn new(apply: impl Fn(f64) + 'static) -> Rc<Self> {
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.add_css_class("control-level");
        let level = Rc::new(Self {
            scale,
            syncing: Cell::new(false),
            throttle: Throttle::new(apply),
            touched: Cell::new(None),
        });
        let weak = Rc::downgrade(&level);
        level.scale.connect_value_changed(move |scale| {
            if let Some(level) = weak.upgrade()
                && !level.syncing.get()
            {
                level.touched.set(Some(Instant::now()));
                level.throttle.push(scale.value() / 100.0);
            }
        });
        level
    }

    /// Moves the knob to the system's `position`, unless the listener is in the middle of moving it.
    fn show(&self, position: f64) {
        if self.touched.get().is_some_and(|at| at.elapsed() < QUIET) {
            return;
        }
        self.syncing.set(true);
        self.scale.set_value(position * 100.0);
        self.syncing.set(false);
    }
}

struct Panel {
    stack: gtk::Stack,
    grid: gtk::Grid,
    wifi: Rc<TileView>,
    bluetooth: Rc<TileView>,
    focus: Rc<TileView>,
    dark: Rc<TileView>,
    vpn: Rc<vpn::VpnTile>,
    airplane: Option<Rc<airplane::AirplaneTile>>,
    display: gtk::Box,
    brightness: Rc<Level>,
    backlight: Rc<RefCell<Option<Backlight>>>,
    sound: gtk::Box,
    volume: Rc<Level>,
    mute: gtk::Button,
    output: Rc<Cell<Option<u32>>>,
    muted: Rc<Cell<bool>>,
    strip: Rc<strip::Strip>,
    radio: RefCell<Reading>,
    focused: Cell<bool>,
    open: Cell<bool>,
    tasks: RefCell<Vec<glib::JoinHandle<()>>>,
}

impl Panel {
    fn new(wifi_source: &wifi::Source, volume_source: &Shared<Snapshot>) -> Rc<Self> {
        let wifi = Rc::new(TileView::new("lucide-wifi-symbolic", "Wi-Fi"));
        let bluetooth = Rc::new(TileView::new("lucide-bluetooth-symbolic", "Bluetooth"));
        let focus = Rc::new(TileView::new("lucide-moon-symbolic", "Do Not Disturb"));
        let dark = Rc::new(TileView::new("lucide-sun-symbolic", "Dark mode"));
        let grid = gtk::Grid::builder()
            .column_spacing(8)
            .row_spacing(8)
            .column_homogeneous(true)
            .build();

        let display_icon = gtk::Image::from_icon_name("lucide-sun-symbolic");
        display_icon.add_css_class("control-level-icon");
        let backlight = Rc::new(RefCell::new(None::<Backlight>));
        let brightness = Level::new({
            let backlight = backlight.clone();
            move |position| {
                if let Some(backlight) = &*backlight.borrow() {
                    display::set(backlight, state::display_percent(position));
                }
            }
        });
        let display = Self::level_row(&display_icon, &brightness.scale);

        let mute = gtk::Button::from_icon_name("lucide-volume-2-symbolic");
        mute.add_css_class("control-level-button");
        let output = Rc::new(Cell::new(None::<u32>));
        let muted = Rc::new(Cell::new(false));
        let volume = Level::new({
            let (output, muted) = (output.clone(), muted.clone());
            move |position| {
                if let Some(id) = output.get() {
                    // Dragging the level up means to be heard.
                    if state::unmute_on_drag(muted.get(), position) {
                        audio::toggle_mute(id);
                        muted.set(false);
                    }
                    audio::set_volume(id, position as f32);
                }
            }
        });
        let sound = Self::level_row(&mute, &volume.scale);
        let outputs = gtk::Button::from_icon_name("lucide-chevron-right-symbolic");
        outputs.add_css_class("control-level-button");
        outputs.set_tooltip_text(Some("Choose the output"));
        speak::name(&outputs, "Choose the output");
        speak::name(&brightness.scale, "Brightness");
        speak::name(&volume.scale, "Volume");
        sound.append(&outputs);

        let strip = strip::Strip::new();
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.add_css_class("control-panel");
        widget.set_width_request(300);
        widget.append(&grid);
        let networks = link("Wi-Fi networks");
        widget.append(&networks);
        let caption = |text: &str| {
            let label = menu::caption(text);
            label.add_css_class("control-caption");
            label
        };
        let display_caption = caption("Display");
        let sound_caption = caption("Sound");
        for part in [
            display_caption.upcast_ref::<gtk::Widget>(),
            display.upcast_ref(),
            sound_caption.upcast_ref(),
            sound.upcast_ref(),
        ] {
            widget.append(part);
        }
        widget.append(&strip.widget);
        // A caption goes with its slider.
        display
            .bind_property("visible", &display_caption, "visible")
            .sync_create()
            .build();
        sound
            .bind_property("visible", &sound_caption, "visible")
            .sync_create()
            .build();

        // The pages the two ways in lead to; the panel is the size of the one shown.
        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(true);
        stack.set_vhomogeneous(false);
        stack.set_width_request(300);
        slide(&stack);
        stack.add_named(&widget, Some(MAIN));
        let back = |stack: &gtk::Stack| {
            let button = gtk::Button::from_icon_name("lucide-chevron-left-symbolic");
            button.add_css_class("control-level-button");
            button.set_tooltip_text(Some("Back"));
            speak::name(&button, "Back to the Control Center");
            let stack = stack.downgrade();
            button.connect_clicked(move |_| {
                if let Some(stack) = stack.upgrade() {
                    stack.set_visible_child_name(MAIN);
                }
            });
            button
        };
        let page = |back: gtk::Button, content: &gtk::Box| {
            let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
            page.add_css_class("control-panel");
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            head.append(&back);
            page.append(&head);
            page.append(content);
            (page, head)
        };
        let (networks_page, _) = page(back(&stack), &wifi::panel(wifi_source));
        stack.add_named(&networks_page, Some(NETWORKS));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        list.append(&menu::heading("Output"));
        list.append(&volume::outputs(volume_source));
        let (outputs_page, _) = page(back(&stack), &list);
        stack.add_named(&outputs_page, Some(OUTPUTS));
        // The VPN tile comes and goes with the profiles on disk, so it puts the tiles in order again.
        let relayout: Rc<RefCell<Weak<Panel>>> = Rc::default();
        let vpn = vpn::VpnTile::new(&stack, back(&stack), {
            let relayout = relayout.clone();
            move || {
                if let Some(panel) = relayout.borrow().upgrade() {
                    panel.layout();
                }
            }
        });
        widget.insert_child_after(&vpn.note, Some(&grid));
        // None without a home: there is nowhere to keep what to switch back on.
        let airplane = airplane::hub().map(|hub| {
            let relayout = relayout.clone();
            airplane::AirplaneTile::new(hub, &stack, back(&stack), move || {
                if let Some(panel) = relayout.borrow().upgrade() {
                    panel.layout();
                }
            })
        });
        if let Some(airplane) = &airplane {
            widget.insert_child_after(&airplane.under, Some(&vpn.note));
        }
        networks.connect_clicked({
            let (stack, wifi_source) = (stack.downgrade(), wifi_source.clone());
            move |_| {
                if let Some(stack) = stack.upgrade() {
                    wifi_source.scan();
                    stack.set_visible_child_name(NETWORKS);
                }
            }
        });
        outputs.connect_clicked({
            let stack = stack.downgrade();
            move |_| {
                if let Some(stack) = stack.upgrade() {
                    stack.set_visible_child_name(OUTPUTS);
                }
            }
        });

        let panel = Rc::new(Self {
            stack,
            grid,
            wifi,
            bluetooth,
            focus,
            dark,
            vpn,
            airplane,
            display,
            brightness,
            backlight,
            sound,
            volume,
            mute,
            output,
            muted,
            strip,
            radio: RefCell::default(),
            focused: Cell::new(false),
            open: Cell::new(false),
            tasks: RefCell::default(),
        });
        *relayout.borrow_mut() = Rc::downgrade(&panel);
        panel.wire(wifi_source, volume_source);
        // The way to the networks goes with the Wi-Fi tile: no Wi-Fi device, no row.
        panel
            .wifi
            .button
            .bind_property("visible", &networks, "visible")
            .sync_create()
            .build();
        panel
    }

    fn level_row(icon: &impl IsA<gtk::Widget>, scale: &gtk::Scale) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("control-level-row");
        row.append(icon);
        row.append(scale);
        row
    }

    fn wire(self: &Rc<Self>, wifi_source: &wifi::Source, volume_source: &Shared<Snapshot>) {
        // Wi-Fi: the bar's own backend; a click turns the radio on or off.
        let weak = Rc::downgrade(self);
        wifi_source.state().watch(&self.wifi.button, {
            let weak = weak.clone();
            move |_, state| {
                if let Some(panel) = weak.upgrade() {
                    panel.wifi.show(state::wifi_tile(state.status()).as_ref());
                    panel.layout();
                }
            }
        });
        self.wifi.button.connect_clicked({
            let wifi_source = wifi_source.clone();
            move |_| {
                let on = matches!(wifi_source.state().get().status(), wifi::Wifi::Off);
                wifi_source.set_powered(on);
            }
        });

        // Dark mode: the theme says what it is, and a click writes the other.
        theme::on_change({
            let weak = weak.clone();
            move |look| {
                if let Some(panel) = weak.upgrade() {
                    panel.show_dark(look);
                }
            }
        });
        self.show_dark(&theme::look());
        self.dark.button.connect_clicked(|_| write_dark_mode());

        // Bluetooth and Focus are read while the panel is open; a click acts at once and the read follows.
        self.bluetooth.button.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.toggle_bluetooth();
                }
            }
        });
        self.focus.button.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.toggle_focus();
                }
            }
        });
        self.bluetooth.show(None);
        self.focus.show(Some(&state::focus_tile(false)));
        self.layout();

        // Sound: the default output, as the bar's volume icon follows it.
        let sound = weak.clone();
        volume_source.watch(&self.sound, move |_, snapshot| {
            if let Some(panel) = sound.upgrade() {
                panel.show_sound(snapshot);
            }
        });
        self.mute.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(id) = weak.upgrade().and_then(|panel| panel.output.get()) {
                    audio::toggle_mute(id);
                }
            }
        });

        // Display: the backlight, read as the panel opens.
        self.display.set_visible(false);

        // The music that plays.
        mpris::hub().summary().watch(&self.strip.widget, {
            let weak = weak.clone();
            move |_, summary| {
                if let Some(panel) = weak.upgrade() {
                    panel.strip.show(summary);
                }
            }
        });
    }

    /// Puts the tiles that exist in two columns, in order.
    fn layout(&self) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let tiles = [
            &self.wifi,
            &self.bluetooth,
            &self.focus,
            &self.dark,
            &self.vpn.view,
        ];
        let airplane = self.airplane.as_ref().map(|airplane| &airplane.view);
        let mut index = 0;
        for tile in tiles.into_iter().chain(airplane) {
            if tile.button.get_visible() {
                self.grid.attach(&tile.button, index % 2, index / 2, 1, 1);
                index += 1;
            }
        }
    }

    fn show_dark(&self, look: &theme::Look) {
        self.dark
            .show(Some(&state::dark_tile(look.theme.theme, look.dark)));
    }

    fn show_sound(&self, snapshot: &Snapshot) {
        let level = snapshot.output().and_then(|output| output.level);
        self.output.set(snapshot.default_output);
        self.sound.set_visible(level.is_some());
        let Some(level) = level else { return };
        self.volume.show(f64::from(level.volume));
        self.muted.set(level.muted);
        self.mute
            .set_icon_name(state::sound_icon(level.volume, level.muted));
        let mute = if level.muted { "Unmute" } else { "Mute" };
        self.mute.set_tooltip_text(Some(mute));
        speak::name(&self.mute, mute);
    }

    fn show_bluetooth(&self, reading: Reading) {
        self.bluetooth
            .show(state::bluetooth_tile(&reading.state).as_ref());
        *self.radio.borrow_mut() = reading;
        self.layout();
    }

    fn show_focus(&self, on: bool) {
        self.focused.set(on);
        self.focus.show(Some(&state::focus_tile(on)));
    }

    fn toggle_focus(self: &Rc<Self>) {
        let on = !self.focused.get();
        self.show_focus(on);
        glib::spawn_future_local(async move {
            let set = async { focus::set(&session().await?, on).await };
            if let Err(err) = set.await {
                eprintln!("control: do not disturb: {err}");
            }
        });
    }

    fn toggle_bluetooth(self: &Rc<Self>) {
        let (adapter, powered) = {
            let radio = self.radio.borrow();
            (
                radio.adapter.clone(),
                !matches!(radio.state, Bluetooth::Off),
            )
        };
        let Some(adapter) = adapter else { return };
        glib::spawn_future_local(async move {
            let set = async {
                bluetooth::set_powered(&display::system().await?, &adapter, !powered).await
            };
            if let Err(err) = set.await {
                eprintln!("control: bluetooth: {err}");
            }
        });
    }

    /// The panel opens or closes. Opening reads what isn't watched; closing stops what was started.
    fn set_open(self: &Rc<Self>, open: bool) {
        if self.open.replace(open) == open {
            return;
        }
        self.strip.set_open(open);
        if let Some(airplane) = &self.airplane {
            airplane.set_open(open);
        }
        for task in self.tasks.borrow_mut().drain(..) {
            task.abort();
        }
        self.brightness.throttle.flush();
        self.volume.throttle.flush();
        if !open {
            return;
        }
        // The VPN profiles: from disk, once.
        self.vpn.refresh();
        // Brightness: from sysfs, once.
        let backlight = Backlight::find();
        if let Some(backlight) = &backlight {
            self.brightness
                .show(state::display_position(backlight.percent()));
        }
        self.display.set_visible(backlight.is_some());
        *self.backlight.borrow_mut() = backlight;

        let weak = Rc::downgrade(self);
        let mut tasks = self.tasks.borrow_mut();
        tasks.push(glib::spawn_future_local({
            let weak = weak.clone();
            async move {
                let on = match session().await {
                    Ok(connection) => focus::read(&connection).await,
                    Err(_) => false,
                };
                if let Some(panel) = weak.upgrade() {
                    panel.show_focus(on);
                }
            }
        }));
        tasks.push(glib::spawn_future_local(async move {
            if let Err(err) = watch_bluetooth(weak).await {
                eprintln!("control: bluetooth: {err}");
            }
        }));
    }
}

/// Shows BlueZ's state and keeps it up to date, until the task is dropped with the panel's closing.
async fn watch_bluetooth(weak: Weak<Panel>) -> zbus::Result<()> {
    let connection = display::system().await?;
    let (changed, changes) = async_channel::bounded::<()>(1);
    // The watch runs inside this task, not as one of its own: dropping this task (the panel closing) drops it too,
    // where a task of its own would stay behind until logout.
    let watching = bluetooth::watch(&connection, move || {
        let _ = changed.try_send(());
    });
    let showing = async {
        loop {
            let reading = bluetooth::read(&connection).await.unwrap_or_default();
            match weak.upgrade() {
                Some(panel) => panel.show_bluetooth(reading),
                None => break,
            }
            if changes.recv().await.is_err() {
                break;
            }
        }
    };
    futures_util::future::select(std::pin::pin!(watching), std::pin::pin!(showing)).await;
    Ok(())
}

/// Writes the other of light and dark into the user's `theme.toml`; the desktop follows the file.
fn write_dark_mode() {
    let mode = state::dark_toggle(theme::look().dark);
    let mut paths = autark_common::config::paths("theme").into_iter();
    let (Some(user), Some(system)) = (paths.next(), paths.next()) else {
        eprintln!("control: no home to write theme.toml in");
        return;
    };
    let current = std::fs::read_to_string(&user)
        .or_else(|_| std::fs::read_to_string(&system))
        .unwrap_or_default();
    let text = state::with_theme_mode(&current, mode);
    let written = user
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| autark_common::files::write_atomically(&user, text.as_bytes()));
    if let Err(err) = written {
        eprintln!("control: {}: {err}", user.display());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gtk::glib;
    use gtk::prelude::*;

    use super::{MAIN, NETWORKS, slide};

    #[test]
    fn frosts_panel_is_glass_and_linens_black_and_its_stylesheet_moves_nothing() {
        let css = include_str!("control.css");
        // Motion is drawn: the popover's appearance (menu.rs) and the stack's slide, never a CSS transition on a
        // size, a margin or a padding, which would resize the popup on every frame.
        assert!(!css.contains("transition") && !css.contains("animation"));
        let rules = crate::frost::rules(css);
        for (selector, body) in &rules {
            for part in selector.split(',').map(str::trim) {
                // Every rule is under the Control Center's own popover, so it touches no other panel.
                assert!(part.starts_with("popover.panel.control-center"), "{part}");
                // A colour of its own is Linen's black and white. Under Frost there are only tokens.
                if body.contains('#') || body.contains("rgb") {
                    assert!(
                        part.contains(":not(.frost)"),
                        "{part} has a colour in Frost"
                    );
                }
            }
        }
        // Linen's panel is black. Frost's takes the menu glass from bar.css, and nothing here paints over it.
        let fill = |wanted: &str| {
            crate::frost::rules(concat!(
                include_str!("../bar.css"),
                include_str!("control.css")
            ))
            .into_iter()
            .filter(|(selector, _)| selector.split(',').any(|s| s.trim() == wanted))
            .flat_map(|(_, body)| {
                body.split(';')
                    .filter_map(|line| line.split_once(':'))
                    .filter(|(name, _)| name.trim() == "background-color")
                    .map(|(_, value)| value.trim().to_owned())
                    .collect::<Vec<_>>()
            })
            .next_back()
        };
        assert_eq!(
            fill("popover.panel.control-center:not(.frost) > contents").as_deref(),
            Some("#000000")
        );
        assert_eq!(
            fill("popover.panel.frost > contents").as_deref(),
            Some("@glass_menu")
        );
        assert_eq!(fill("popover.panel.control-center.frost > contents"), None);
        // The level is read against the glass, so it is the main ink, not an accent.
        assert_eq!(
            fill("popover.panel.control-center.frost scale.control-level highlight").as_deref(),
            Some("@text")
        );
    }

    /// The two pages of a panel's stack, of different heights, in a window on a display of its own.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn control_pages_slide_at_one_height_and_the_height_is_let_go_after() {
        gtk::init().expect("a display");
        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        stack.set_hhomogeneous(true);
        // A window does not shrink round its child as a popup does: the stack is its own size at the top.
        stack.set_valign(gtk::Align::Start);
        let page = |height: i32| {
            let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
            page.set_size_request(300, height);
            page
        };
        let (short, tall) = (page(100), page(260));
        stack.add_named(&short, Some(MAIN));
        stack.add_named(&tall, Some(NETWORKS));
        slide(&stack);
        assert_eq!(
            stack.transition_type(),
            gtk::StackTransitionType::SlideLeftRight
        );
        assert_eq!(stack.transition_duration(), 200);
        let window = gtk::Window::builder().child(&stack).build();
        window.present();
        let context = glib::MainContext::default();
        let run = |done: &dyn Fn() -> bool| {
            for _ in 0..400 {
                while context.iteration(false) {}
                if done() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        run(&|| stack.is_mapped() && stack.height() == 100);
        assert_eq!(stack.height(), 100);
        // Going to the taller page: the popup takes the taller height at once and keeps it for the whole slide.
        stack.set_visible_child_name(NETWORKS);
        assert!(stack.is_transition_running());
        let heights = std::cell::RefCell::new(std::collections::BTreeSet::new());
        run(&|| {
            heights.borrow_mut().insert(stack.height());
            !stack.is_transition_running()
        });
        assert!(!stack.is_transition_running());
        let mut heights = heights.take();
        heights.remove(&100);
        assert_eq!(heights.len(), 1, "one height during the slide: {heights:?}");
        // And back to the short one: the tall height stays until it has settled, then the page's own.
        stack.set_visible_child_name(MAIN);
        assert!(stack.is_transition_running());
        assert_eq!(stack.height_request(), 260);
        run(&|| !stack.is_transition_running() && stack.height() == 100);
        assert_eq!(stack.height_request(), -1);
        assert_eq!(stack.height(), 100);
        // With motion off, a page change is one frame and holds nothing.
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(false);
        stack.set_visible_child_name(NETWORKS);
        assert!(!stack.is_transition_running());
        assert_eq!(stack.height_request(), -1);
        window.close();
    }

    #[test]
    fn the_stylesheet_is_the_bars_after_bar_css() {
        let main = include_str!("../main.rs");
        assert!(main.contains(r#"include_str!("control/control.css")"#));
    }
}

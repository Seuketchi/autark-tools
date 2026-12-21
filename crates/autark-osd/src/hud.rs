//! The HUD the Frost look shows for a key press: a small `glass_thick` panel at the top right with the icon, the
//! title and, where there is a level, a 4 px track. It is a layer-shell window of this process, shown for a moment;
//! under Linen the keys still send a pop-up to the notification daemon (see `main.rs`), so Linen draws what it did.
//!
//! Wayfire blurs a layer surface by its namespace: `autark-osd`.
//!
//! A held key starts one process per repeat. The process is a unique `gtk::Application` (`org.autark.Osd`): the
//! first shows the HUD, and each later one hands its content to it through GApplication's D-Bus (the `show` action)
//! and ends. The HUD goes 1.5 s after the last update.
//!
//! It fades in and out over `motion::FAST`, and the track eases to a new level with `SPRING_SETTLE`, both on the
//! window's frame clock and only while they move (nothing ticks at rest). With `reduce_motion` all of it is instant.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use autark_common::motion::{self, Drive, SPRING_SETTLE, SpringValue};
use autark_common::theme;
use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

/// The layer-shell namespace, for the compositor's blur rule.
pub const NAMESPACE: &str = "autark-osd";
const APP_ID: &str = "org.autark.Osd";
const CSS: &str = include_str!("hud.css");
/// How long it stays up after the last update.
pub const SHOWN: Duration = Duration::from_millis(1500);
/// Below the bar (the margin counts from its exclusive zone) and in from the right edge, where macOS puts it.
const MARGIN_TOP: i32 = 12;
const MARGIN_RIGHT: i32 = 12;
const WIDTH: i32 = 280;

/// What a HUD says.
pub struct Content<'a> {
    pub icon: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    /// A level from 0 to 1 for the track; none for a key with no level.
    pub level: Option<f64>,
}

/// The track's level for a pop-up's percent (negative: none), kept inside 0 to 1.
pub fn level(percent: i32) -> Option<f64> {
    (percent >= 0).then(|| f64::from(percent.min(100)) / 100.0)
}

/// Whether the look draws keys as a HUD.
pub fn wanted() -> bool {
    theme::Theme::load().design == theme::Design::Frost
}

impl Content<'_> {
    /// What the `show` action carries between processes: icon, title, body and a level (below 0: none).
    fn to_variant(&self) -> glib::Variant {
        (self.icon, self.title, self.body, self.level.unwrap_or(-1.0)).to_variant()
    }
}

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

/// The level track: a spring that carries the fraction to each new level, with a jump where there is nothing to
/// come from (the first level, or the first after a key with none) or motion is off.
struct Level {
    spring: SpringValue,
    shown: bool,
}

impl Level {
    fn new() -> Self {
        Self {
            spring: SpringValue::new(SPRING_SETTLE, 0.0).with_precision(0.001),
            shown: false,
        }
    }

    /// Heads for `level`; says whether the track has to be stepped on the frame clock.
    fn to(&mut self, level: Option<f64>, animate: bool) -> bool {
        let Some(level) = level else {
            self.shown = false;
            self.spring.set(0.0);
            return false;
        };
        if animate && self.shown {
            self.spring.go(level);
        } else {
            self.spring.set(level);
        }
        self.shown = true;
        self.spring.running()
    }

    fn step(&mut self, frame_time: i64) -> bool {
        self.spring.step(frame_time);
        self.spring.running()
    }

    fn fraction(&self) -> f64 {
        self.spring.value().clamp(0.0, 1.0)
    }
}

/// The widgets of the HUD, so a later key press can change what they say.
struct Hud {
    window: gtk::Window,
    icon: gtk::Image,
    title: gtk::Label,
    track: gtk::ProgressBar,
    body: gtk::Label,
    fade: Rc<RefCell<Fade>>,
    fading: Drive,
    level: Rc<RefCell<Level>>,
    easing: Drive,
}

impl Hud {
    fn new(frost: bool) -> Self {
        let window = gtk::Window::new();
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Right, true);
        window.set_margin(Edge::Top, MARGIN_TOP);
        window.set_margin(Edge::Right, MARGIN_RIGHT);
        window.set_default_size(WIDTH, -1);
        window.add_css_class("osd");
        if frost {
            window.add_css_class("frost");
        }

        let hud = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        hud.add_css_class("hud");
        let icon = gtk::Image::new();
        icon.set_pixel_size(24);
        icon.set_valign(gtk::Align::Center);
        icon.add_css_class("glyph");
        hud.append(&icon);

        let text = gtk::Box::new(gtk::Orientation::Vertical, 8);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(None);
        title.set_xalign(0.0);
        title.add_css_class("title");
        let track = gtk::ProgressBar::new();
        track.add_css_class("track");
        let body = gtk::Label::new(None);
        body.set_xalign(0.0);
        body.set_wrap(true);
        body.add_css_class("body");
        text.append(&title);
        text.append(&track);
        text.append(&body);
        hud.append(&text);
        window.set_child(Some(&hud));
        Self {
            window,
            icon,
            title,
            track,
            body,
            fade: Rc::new(RefCell::new(Fade::new(1.0))),
            fading: Drive::default(),
            level: Rc::new(RefCell::new(Level::new())),
            easing: Drive::default(),
        }
    }

    /// Fades the window to `target` (1 in, 0 out) and then calls `done`, unless it is sent somewhere else first.
    /// With motion off it is there at once.
    fn fade_to(&self, target: f64, done: impl Fn() + 'static) {
        if !motion::enabled() {
            self.fading.stop();
            self.fade.borrow_mut().set(target);
            self.window.set_opacity(target);
            done();
            return;
        }
        if self.fade.borrow().value == target && !self.fading.running() {
            done();
            return;
        }
        self.fade.borrow_mut().go(target);
        let (fade, window) = (self.fade.clone(), self.window.downgrade());
        self.fading.start(&self.window, move |frame_time| {
            let Some(window) = window.upgrade() else {
                return false;
            };
            let more = fade.borrow_mut().step(frame_time);
            window.set_opacity(fade.borrow().value);
            if !more {
                done();
            }
            more
        });
    }

    /// Before the window is first shown, so its first frame is clear rather than a flash of the whole HUD.
    fn start_clear(&self) {
        if motion::enabled() {
            self.fade.borrow_mut().set(0.0);
            self.window.set_opacity(0.0);
        }
    }

    fn set(&self, icon: &str, title: &str, body: &str, level: Option<f64>) {
        self.icon.set_icon_name(Some(icon));
        self.title.set_label(title);
        self.track.set_visible(level.is_some());
        let animate = motion::enabled();
        let moving = self.level.borrow_mut().to(level, animate);
        self.track.set_fraction(self.level.borrow().fraction());
        if moving {
            let (state, track) = (self.level.clone(), self.track.downgrade());
            self.easing.start(&self.track, move |frame_time| {
                let Some(track) = track.upgrade() else {
                    return false;
                };
                let more = state.borrow_mut().step(frame_time);
                track.set_fraction(state.borrow().fraction());
                more
            });
        } else {
            self.easing.stop();
        }
        // A key with a level says it with the track; the text bar is only for the pop-up.
        self.body.set_label(body);
        self.body.set_visible(level.is_none() && !body.is_empty());
    }
}

/// Shows the HUD for `content`, or, if one is already up, changes what it says; returns when it is gone (the first
/// process) or at once (a later one). Fails (and shows nothing) where there is no display or session bus.
pub fn show(content: &Content, shown: Duration) -> Result<(), String> {
    gtk::init().map_err(|error| error.to_string())?;
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::empty());
    let hud: Rc<std::cell::OnceCell<Rc<Hud>>> = Rc::default();
    let main_loop = glib::MainLoop::new(None, false);
    // Each update starts the countdown again; a countdown that isn't the latest does nothing.
    let latest = Rc::new(Cell::new(0u64));
    let update = {
        let (hud, main_loop, latest) = (hud.clone(), main_loop.clone(), latest.clone());
        move |icon: &str, title: &str, body: &str, level: Option<f64>| {
            let hud = hud.get_or_init(|| {
                theme::install(CSS);
                let hud = Hud::new(theme::look().theme.design == theme::Design::Frost);
                hud.start_clear();
                hud.window.present();
                Rc::new(hud)
            });
            hud.set(icon, title, body, level);
            // New content brings it back up, also from halfway through fading out.
            hud.fade_to(1.0, || {});
            let mine = latest.get() + 1;
            latest.set(mine);
            let (hud, main_loop, latest) = (Rc::clone(hud), main_loop.clone(), latest.clone());
            glib::timeout_add_local_once(shown, move || {
                if latest.get() == mine {
                    // The loop ends once it has faded; an update meanwhile turns the fade round and ends nothing.
                    let (main_loop, latest) = (main_loop.clone(), latest.clone());
                    hud.fade_to(0.0, move || {
                        if latest.get() == mine {
                            main_loop.quit();
                        }
                    });
                }
            });
        }
    };
    let action = gio::SimpleAction::new(
        "show",
        Some(glib::VariantTy::new("(sssd)").expect("a type")),
    );
    action.connect_activate(move |_, parameter| {
        if let Some((icon, title, body, level)) =
            parameter.and_then(|parameter| parameter.get::<(String, String, String, f64)>())
        {
            update(&icon, &title, &body, (level >= 0.0).then_some(level));
        }
    });
    app.add_action(&action);
    app.register(gio::Cancellable::NONE)
        .map_err(|error| format!("the session bus: {error}"))?;

    if app.is_remote() {
        // The HUD is in another process: tell it, make sure the call is on the wire, and end.
        app.activate_action("show", Some(&content.to_variant()));
        if let Some(connection) = app.dbus_connection() {
            connection
                .flush_sync(gio::Cancellable::NONE)
                .map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    action.activate(Some(&content.to_variant()));
    main_loop.run();
    if let Some(hud) = hud.get() {
        hud.window.close();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The selector of each rule in the stylesheet.
    fn selectors(css: &str) -> Vec<String> {
        let mut text = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            text.push_str(&rest[..start]);
            rest = &rest[rest[start..]
                .find("*/")
                .map_or(rest.len(), |end| start + end + 2)..];
        }
        text.push_str(rest);
        text.split('}')
            .filter_map(|rule| rule.split('{').next())
            .map(|selector| selector.trim().to_owned())
            .filter(|selector| !selector.is_empty())
            .collect()
    }

    /// Frame times at `hz` from 1 s, in microseconds.
    fn frames(hz: f64) -> impl Iterator<Item = i64> {
        (0..).map(move |n| 1_000_000 + (f64::from(n) * 1e6 / hz).round() as i64)
    }

    #[test]
    fn the_hud_fades_in_over_150_ms_and_stops_ticking_there() {
        let mut fade = Fade::new(0.0);
        fade.go(1.0);
        let mut seen = Vec::new();
        for time in frames(144.0).take(60) {
            let more = fade.step(time);
            seen.push((((time - 1_000_000) as f64) / 1000.0, fade.value));
            if !more {
                break;
            }
        }
        let (end, last) = *seen.last().unwrap();
        assert_eq!(last, 1.0);
        assert!((150.0..=158.0).contains(&end), "done at {end} ms");
        assert!(seen.len() >= 20, "{} frames", seen.len());
        assert!(
            seen.windows(2).all(|pair| pair[1].1 >= pair[0].1),
            "never goes back"
        );
        assert!(!fade.step(9_000_000), "at rest nothing steps");
    }

    #[test]
    fn a_fade_turned_round_goes_back_from_where_it_is() {
        let mut fade = Fade::new(1.0);
        fade.go(0.0);
        let mut times = frames(144.0);
        for _ in 0..10 {
            fade.step(times.next().unwrap());
        }
        let half = fade.value;
        assert!(half > 0.0 && half < 1.0, "{half}");
        fade.go(1.0);
        assert_eq!(fade.value, half, "no jump");
        let start = times.next().unwrap();
        let mut end = start;
        for time in std::iter::once(start).chain(times) {
            end = time;
            if !fade.step(time) {
                break;
            }
        }
        assert_eq!(fade.value, 1.0);
        // Only the rest of the way: shorter than a whole fade.
        assert!(end - start < 150_000, "{} us", end - start);
    }

    #[test]
    fn the_track_goes_between_two_levels_over_frames_not_in_a_jump() {
        let mut track = Level::new();
        // The first level has nothing to come from.
        assert!(!track.to(Some(0.3), true));
        assert_eq!(track.fraction(), 0.3);
        assert!(track.to(Some(0.6), true));
        assert_eq!(track.fraction(), 0.3, "it has not moved yet");
        let mut between = 0;
        let mut last = 0.3;
        for time in frames(144.0) {
            let more = track.step(time);
            let now = track.fraction();
            assert!(now >= last && now <= 0.6, "{now} after {last}");
            if now > 0.3 && now < 0.6 {
                between += 1;
            }
            last = now;
            if !more {
                break;
            }
        }
        assert!(between >= 20, "{between} frames between the values");
        assert_eq!(track.fraction(), 0.6);
        // Retargeted mid-move it goes on from where it is.
        track.to(Some(0.9), true);
        let mut times = frames(144.0);
        for _ in 0..8 {
            track.step(times.next().unwrap());
        }
        let at = track.fraction();
        assert!(at > 0.6 && at < 0.9);
        assert!(track.to(Some(0.7), true));
        assert_eq!(track.fraction(), at);
    }

    #[test]
    fn the_track_jumps_when_motion_is_off_or_it_was_not_showing() {
        let mut track = Level::new();
        track.to(Some(0.2), false);
        assert!(!track.to(Some(0.8), false), "no tick callback starts");
        assert_eq!(track.fraction(), 0.8);
        // A key with no level hides the track; the next level starts from nothing.
        track.to(None, true);
        assert!(!track.to(Some(0.5), true));
        assert_eq!(track.fraction(), 0.5);
    }

    #[test]
    fn the_level_is_a_fraction_of_the_track_or_none() {
        assert_eq!(level(0), Some(0.0));
        assert_eq!(level(60), Some(0.6));
        assert_eq!(level(100), Some(1.0));
        assert_eq!(level(130), Some(1.0));
        assert_eq!(level(-1), None);
    }

    #[test]
    fn every_frost_rule_is_under_the_frost_class_and_no_other_rule_names_it() {
        let rules = selectors(CSS);
        assert!(rules.iter().any(|rule| rule.contains(".frost")));
        for rule in &rules {
            assert!(rule.starts_with("window.osd"), "{rule}");
        }
        // The Linen rules are the ones without `.frost`; each has a Frost counterpart or stands alone.
        let frost: Vec<_> = rules
            .iter()
            .filter(|rule| rule.contains(".frost"))
            .collect();
        for rule in frost {
            assert!(rule.starts_with("window.osd.frost "), "{rule}");
        }
    }

    #[test]
    fn the_frost_rules_use_tokens_and_variables_only() {
        let start = CSS.find("window.osd.frost .hud").expect("the Frost rules");
        let frost = &CSS[start..];
        for token in ["#", "rgb(", "rgba(", "hsl("] {
            assert!(
                !frost.contains(token),
                "a literal colour ({token}) in the Frost rules"
            );
        }
        assert!(frost.contains("@glass_thick"));
        assert!(frost.contains("@track"));
        assert!(frost.contains("var(--radius-panel)"));
        assert!(frost.contains("@glass_edge"));
        assert!(frost.contains("min-height: 4px"));
    }
}

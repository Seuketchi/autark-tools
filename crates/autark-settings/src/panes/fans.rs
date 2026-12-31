//! Fans & Automations: the processor's temperature and the fans, and a switch for each automation. The switches are
//! `automations.toml`'s (the memory warning's is `alerts.toml`'s, which `autark-stats` reads); how each rule stands is
//! what the automations daemon wrote in its state file.

mod picture;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use autark_common::theme::Palette;
use autark_hw::controls::{self, Controls};
use autark_hw::rules::config::{Config, load_switch, save_switch};
use autark_hw::rules::{Rule, State, Status, state_file};
use gtk::glib;
use gtk::prelude::*;

use crate::ui;
use picture::Picture;

/// How often the machine is read.
const EVERY: u32 = 5;
/// The daemon rewrites its state every five seconds: one older than this is from a daemon that has stopped.
const STALE: Duration = Duration::from_secs(15);
const NO_HELPER: &str = "The hardware helper isn't installed";

/// Where the page reads and writes.
struct Places {
    sys: PathBuf,
    state: PathBuf,
    /// Where the switches' files are, instead of the person's and the system's.
    folder: Option<PathBuf>,
}

impl Places {
    fn paths(&self, name: &str) -> Vec<PathBuf> {
        match &self.folder {
            Some(folder) => vec![folder.join(format!("{name}.toml"))],
            None => autark_common::config::paths(name),
        }
    }

    /// How the rules stand, if the daemon has said lately.
    fn said(&self) -> Option<State> {
        let written = std::fs::metadata(&self.state).ok()?.modified().ok()?;
        if written.elapsed().is_ok_and(|age| age > STALE) {
            return None;
        }
        std::fs::read_to_string(&self.state)
            .ok()
            .map(|text| State::from_text(&text))
    }
}

pub fn build() -> gtk::Widget {
    let runtime = glib::user_runtime_dir();
    build_at(Places {
        sys: "/sys".into(),
        state: state_file(&runtime),
        folder: None,
    })
}

/// An automation's row, and what changes on it.
struct Row {
    rule: Rule,
    row: gtk::Box,
    said: gtk::Label,
    switch: gtk::Switch,
}

struct View {
    places: Places,
    picture: Picture,
    stopped: gtk::Box,
    no_helper: gtk::Box,
    rows: Vec<Row>,
    readings: gtk::Box,
    /// Whether a switch is being set to show what is so, and not by hand.
    showing: Cell<bool>,
}

fn build_at(places: Places) -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Fans & Automations", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let picture = Picture::new();
    column.append(&picture.frame);
    let stopped = ui::notice(
        "The automations aren’t running",
        Some("The switches are saved, and take effect once they do."),
        None,
    );
    stopped.set_widget_name("fans:stopped");
    column.append(&stopped);
    let no_helper = ui::notice(
        "The hardware helper isn’t installed.",
        Some("Two of the switches below need it."),
        None,
    );
    no_helper.set_widget_name("fans:no-helper");
    column.append(&no_helper);

    let config = Config::load_from(&places.paths("automations"));
    let group = ui::group();
    let rows: Vec<Row> = Rule::ALL
        .into_iter()
        .map(|rule| {
            let (name, note, colour, glyph) = about(rule, &config);
            let tail = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let said = ui::value("");
            said.add_css_class("fans-said");
            said.set_widget_name(&format!("fans:said:{}", rule.key()));
            said.set_wrap(true);
            said.set_max_width_chars(24);
            let switch = gtk::Switch::new();
            switch.set_valign(gtk::Align::Center);
            switch.set_widget_name(&format!("fans:switch:{}", rule.key()));
            ui::name(&switch, name);
            said.set_valign(gtk::Align::Center);
            tail.append(&said);
            tail.append(&switch);
            let row = ui::item(
                &ui::tile(32, colour, glyph),
                name,
                Some(&note),
                Some(tail.upcast_ref()),
            );
            row.add_css_class("fans-rule");
            group.append(&row);
            Row {
                rule,
                row,
                said,
                switch,
            }
        })
        .collect();
    column.append(&ui::section("Automations", None, &group));
    let readings = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&readings);
    ui::status_at_top(&column, &status);

    let view = Rc::new(View {
        places,
        picture,
        stopped,
        no_helper,
        rows,
        readings,
        showing: Cell::default(),
    });
    for row in &view.rows {
        let (weak, rule, status) = (Rc::downgrade(&view), row.rule, status.clone());
        row.switch.connect_state_set(move |switch, on| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if view.showing.get() {
                return glib::Propagation::Proceed;
            }
            let saved = save_switch(&view.places.paths(rule.file()), rule, on);
            status.set_visible(saved.is_err());
            if let Err(error) = saved {
                status.set_label(&format!("Couldn't save that: {error}"));
                view.showing.set(true);
                switch.set_active(!on);
                view.showing.set(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    view.read(true);
    // The line keeps its ten minutes while the window is open; the rest is read only while the page shows.
    let ticking = view.clone();
    let weak = page.downgrade();
    glib::timeout_add_seconds_local(EVERY, move || {
        let Some(page) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if page.is_mapped() {
            ticking.read(true);
        } else if let Some(degrees) = processor(&controls::detect(&ticking.places.sys)) {
            ticking.picture.sample(degrees);
        }
        glib::ControlFlow::Continue
    });
    let mapped = Cell::new(false);
    page.connect_map(move |_| {
        if mapped.replace(true) {
            view.read(false);
        }
    });
    page.upcast()
}

impl View {
    /// Reads the machine, the switches and the daemon's state, and shows them; `sample` takes a reading for the line.
    fn read(&self, sample: bool) {
        let found = controls::detect(&self.places.sys);
        let said_by_daemon = self.places.said();
        let state = said_by_daemon.clone().unwrap_or_default();
        let config = Config::load_from(&self.places.paths("automations"));
        let degrees = processor(&found);
        if sample && let Some(degrees) = degrees {
            self.picture.sample(degrees);
        }
        let boost = state.0.get(&Rule::Boost);
        let boosting =
            std::fs::read_to_string(self.places.sys.join("devices/platform/msi-ec/cooler_boost"))
                .is_ok_and(|text| text.trim() == "on");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let mut helper_missing = false;
        self.showing.set(true);
        for row in &self.rows {
            let status = state.0.get(&row.rule);
            let locked = matches!(status, Some(Status::Unavailable(why)) if is_no_helper(why));
            helper_missing |= locked;
            row.switch.set_sensitive(!locked);
            row.row.set_sensitive(!locked);
            let on = !locked && load_switch(&self.places.paths(row.rule.file()), row.rule);
            row.switch.set_active(on);
            row.switch.set_state(on);
            let words = status.and_then(|status| said(status, now));
            row.said.set_visible(words.is_some());
            row.said.set_label(words.as_deref().unwrap_or_default());
        }
        self.showing.set(false);
        self.no_helper.set_visible(helper_missing);
        self.stopped.set_visible(said_by_daemon.is_none());
        let line = (!helper_missing && boost.is_some() && boost != Some(&Status::Off))
            .then_some(config.boost_on);
        let hot = degrees.is_some_and(|degrees| degrees >= f64::from(config.boost_on));
        let fan = found
            .fans
            .first()
            .map(|fan| (fan.label.as_str(), leading(&fan.value)));
        self.picture
            .show(degrees, boost_words(boosting, boost), fan, line, hot);
        self.show_readings(&found);
    }

    /// The other temperatures, and the fans beyond the one in the picture.
    fn show_readings(&self, found: &Controls) {
        ui::clear(&self.readings);
        let others: Vec<_> = found
            .temperatures
            .iter()
            .filter(|reading| reading.label != "Processor")
            .chain(found.fans.iter().skip(1))
            .collect();
        if others.is_empty() {
            return;
        }
        let group = ui::group();
        for reading in others {
            let row = ui::row(&reading.label, None, &ui::value(&reading.value));
            row.set_widget_name("fans:reading");
            group.append(&row);
        }
        self.readings
            .append(&ui::section("Temperature", None, &group));
    }
}

/// The number a reading starts with: "2150 rpm" is 2150.
fn leading(value: &str) -> u32 {
    value
        .split_whitespace()
        .next()
        .and_then(|number| number.parse().ok())
        .unwrap_or_default()
}

fn processor(found: &Controls) -> Option<f64> {
    found
        .temperatures
        .iter()
        .find(|reading| reading.label == "Processor")
        .map(|reading| f64::from(leading(&reading.value)))
}

fn is_no_helper(why: &str) -> bool {
    why.replace('’', "'") == NO_HELPER
}

/// What a row says beside its switch; `now` is in seconds since 1970. The missing helper is the notice's to say.
fn said(status: &Status, now: u64) -> Option<String> {
    match status {
        Status::On { since } => Some(match now.saturating_sub(*since) / 60 {
            0 => "On now".to_owned(),
            minutes => format!("On for {minutes} min"),
        }),
        Status::Paused => Some("Paused: you changed it".to_owned()),
        Status::Unavailable(why) => (!is_no_helper(why)).then(|| why.clone()),
        Status::Off | Status::Waiting => None,
    }
}

/// The line under the temperature. `on` is what the laptop's controller says.
fn boost_words(on: bool, status: Option<&Status>) -> &'static str {
    match status {
        _ if on => "Cooler Boost is on",
        Some(Status::Waiting) => "Cooler Boost is waiting",
        _ => "Cooler Boost is off",
    }
}

type Colour = fn(&Palette) -> &str;

/// A rule's name, what it does, and its tile.
fn about(rule: Rule, config: &Config) -> (&'static str, String, Colour, &'static str) {
    match rule {
        Rule::Boost => (
            "Cooler Boost when hot",
            format!(
                "Comes on at {} °C when plugged in, goes off at {} °C. It is loud.",
                config.boost_on, config.boost_off
            ),
            |palette| &palette.sys_orange,
            "M12 10C11 6 12 3 15 4C17 5 16 9 13.7 11M14 12.5C18 11.5 21 13 20 15.5C19 17.8 15 16.5 13 14M10.5 13.5C9 17 6 19 4.5 17C3 15 5 12 10 11.5M12 10.5a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3z",
        ),
        Rule::Cooler => (
            "Keep the CPU cooler",
            format!(
                "It holds itself at {} °C, plugged in or not. That can cost some speed.",
                config.ceiling
            ),
            |palette| &palette.sys_cyan,
            "M10 13.5V5a2 2 0 0 1 4 0v8.5a4 4 0 1 1-4 0zM12 9v8",
        ),
        Rule::KeyboardIdle => (
            "Keyboard light off when locked or idle",
            format!(
                "Goes off when you lock or after {} idle, and comes back with you.",
                match config.idle_minutes {
                    1 => "1 minute".to_owned(),
                    minutes => format!("{minutes} minutes"),
                }
            ),
            |palette| &palette.sys_indigo,
            "M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z",
        ),
        Rule::Background => (
            "Slow background work",
            "When apps have to wait, background apps get less of the processor.".to_owned(),
            |palette| &palette.sys_blue,
            "M12 4l9 5l-9 5l-9-5zM3 14l9 5l9-5",
        ),
        Rule::Memory => (
            "Memory warning",
            "Says when memory runs low, with a Force Quit button.".to_owned(),
            |palette| &palette.sys_red,
            "M3 7h18v9H3zM7 10v3M12 10v3M17 10v3M6 16v3M12 16v3M18 16v3",
        ),
    }
}

#[cfg(test)]
mod tests {
    use autark_hw::rules::config::load_switch;

    use super::super::system::find;
    use super::*;
    use crate::ui::tests::settle;

    fn since(seconds_ago: u64) -> Status {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("a clock")
            .as_secs();
        Status::On {
            since: now - seconds_ago,
        }
    }

    #[test]
    fn a_rule_says_what_it_is_doing() {
        let at = |ago: u64| said(&Status::On { since: 1000 - ago }, 1000);
        assert_eq!(at(30).as_deref(), Some("On now"));
        assert_eq!(at(250).as_deref(), Some("On for 4 min"));
        assert_eq!(
            said(&Status::Paused, 0).as_deref(),
            Some("Paused: you changed it")
        );
        assert_eq!(said(&Status::Waiting, 0), None);
        assert_eq!(said(&Status::Off, 0), None);
        // The notice above the switches says this one.
        let no_helper = Status::Unavailable("The hardware helper isn’t installed".to_owned());
        assert_eq!(said(&no_helper, 0), None);
        assert_eq!(
            said(
                &Status::Unavailable("This laptop has no Cooler Boost".into()),
                0
            )
            .as_deref(),
            Some("This laptop has no Cooler Boost")
        );
    }

    #[test]
    fn the_picture_says_how_cooler_boost_stands() {
        assert_eq!(boost_words(true, None), "Cooler Boost is on");
        assert_eq!(
            boost_words(false, Some(&Status::Waiting)),
            "Cooler Boost is waiting"
        );
        assert_eq!(
            boost_words(false, Some(&Status::Paused)),
            "Cooler Boost is off"
        );
        assert_eq!(boost_words(false, None), "Cooler Boost is off");
    }

    /// A made-up laptop: its sysfs, the daemon's state file, and a folder for the switches.
    struct Laptop(tempfile::TempDir);

    impl Laptop {
        fn new(celsius: u32, rpm: u32, boost: &str) -> Self {
            let laptop = Self(tempfile::tempdir().expect("a folder"));
            let milli = format!("{}\n", celsius * 1000);
            for (file, text) in [
                ("class/hwmon/hwmon0/name", "coretemp\n"),
                ("class/hwmon/hwmon0/temp1_label", "Package id 0\n"),
                ("class/hwmon/hwmon0/temp1_input", &milli),
                ("class/hwmon/hwmon1/name", "nvme\n"),
                ("class/hwmon/hwmon1/temp1_label", "Composite\n"),
                ("class/hwmon/hwmon1/temp1_input", "41000\n"),
                ("class/hwmon/hwmon2/name", "msi_wmi_platform\n"),
                ("class/hwmon/hwmon2/fan1_input", &format!("{rpm}\n")),
                ("devices/platform/msi-ec/cooler_boost", boost),
            ] {
                let path = laptop.0.path().join("sys").join(file);
                std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
                std::fs::write(path, text).expect("written");
            }
            laptop
        }

        fn state(&self, rules: &[(Rule, Status)]) {
            let state = State(rules.iter().cloned().collect());
            std::fs::write(self.0.path().join("state"), state.to_text()).expect("written");
        }

        fn page(&self) -> gtk::Widget {
            let page = build_at(Places {
                sys: self.0.path().join("sys"),
                state: self.0.path().join("state"),
                folder: Some(self.0.path().to_owned()),
            });
            settle(100);
            page
        }

        fn on(&self, rule: Rule) -> bool {
            let file = self.0.path().join(format!("{}.toml", rule.file()));
            load_switch(&[file], rule)
        }
    }

    fn said_on(page: &gtk::Widget, name: &str) -> Option<String> {
        find(page, name)
            .and_downcast::<gtk::Label>()
            .filter(|label| label.is_visible())
            .map(|label| label.label().to_string())
    }

    fn switch(page: &gtk::Widget, rule: Rule) -> gtk::Switch {
        find(page, &format!("fans:switch:{}", rule.key()))
            .and_downcast()
            .expect("a switch")
    }

    fn all(status: Status) -> Vec<(Rule, Status)> {
        [
            Rule::Boost,
            Rule::Cooler,
            Rule::KeyboardIdle,
            Rule::Background,
        ]
        .map(|rule| (rule, status.clone()))
        .to_vec()
    }

    #[test]
    #[ignore = "needs a display"]
    fn calm_hot_and_paused_are_each_said() {
        gtk::init().expect("a display");
        let calm = Laptop::new(54, 2150, "off\n");
        calm.state(&all(Status::Waiting));
        let page = calm.page();
        let picture = |page: &gtk::Widget| {
            ["fans:temp", "fans:words", "fans:rpm"]
                .map(|name| said_on(page, name).unwrap_or_default())
        };
        assert_eq!(
            picture(&page),
            ["54 °C", "Cooler Boost is waiting", "2150 rpm"]
        );
        assert_eq!(said_on(&page, "fans:said:boost"), None);
        assert!(find(&page, "fans:no-helper").is_some_and(|notice| !notice.is_visible()));
        assert!(find(&page, "fans:stopped").is_some_and(|notice| !notice.is_visible()));
        assert!(crate::window::find_row(&page, "SSD").is_some());

        let hot = Laptop::new(89, 5650, "on\n");
        hot.state(&[(Rule::Boost, since(250))]);
        let page = hot.page();
        assert_eq!(picture(&page), ["89 °C", "Cooler Boost is on", "5650 rpm"]);
        assert_eq!(
            said_on(&page, "fans:said:boost").as_deref(),
            Some("On for 4 min")
        );

        let paused = Laptop::new(89, 3555, "off\n");
        paused.state(&[(Rule::Boost, Status::Paused)]);
        let page = paused.page();
        assert_eq!(
            said_on(&page, "fans:said:boost").as_deref(),
            Some("Paused: you changed it")
        );
    }

    #[test]
    #[ignore = "needs a display"]
    fn each_switch_writes_the_key_that_is_read() {
        gtk::init().expect("a display");
        let laptop = Laptop::new(54, 2150, "off\n");
        laptop.state(&all(Status::Waiting));
        let page = laptop.page();
        for rule in Rule::ALL {
            assert!(switch(&page, rule).is_active(), "{rule:?} starts on");
            switch(&page, rule).set_active(false);
            assert!(!laptop.on(rule), "{rule:?} is written off");
        }
        let page = laptop.page();
        for rule in Rule::ALL {
            assert!(!switch(&page, rule).is_active(), "{rule:?} reads off");
            switch(&page, rule).set_active(true);
            assert!(laptop.on(rule), "{rule:?} is written on");
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn without_the_helper_its_two_switches_are_locked() {
        gtk::init().expect("a display");
        let laptop = Laptop::new(54, 2150, "off\n");
        let missing = Status::Unavailable("The hardware helper isn’t installed".to_owned());
        laptop.state(&[
            (Rule::Boost, missing.clone()),
            (Rule::Cooler, missing),
            (Rule::KeyboardIdle, Status::Waiting),
            (Rule::Background, Status::Waiting),
        ]);
        let page = laptop.page();
        assert!(find(&page, "fans:no-helper").is_some_and(|notice| notice.is_visible()));
        for rule in [Rule::Boost, Rule::Cooler] {
            let switch = switch(&page, rule);
            assert!(!switch.is_sensitive() && !switch.is_active(), "{rule:?}");
            assert!(laptop.on(rule), "nothing is written for a locked switch");
        }
        for rule in [Rule::KeyboardIdle, Rule::Background, Rule::Memory] {
            assert!(switch(&page, rule).is_sensitive(), "{rule:?}");
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_state_nobody_has_written_lately_is_not_believed() {
        gtk::init().expect("a display");
        let laptop = Laptop::new(54, 2150, "off\n");
        laptop.state(&[(Rule::Boost, Status::Paused)]);
        let file = std::fs::File::options()
            .write(true)
            .open(laptop.0.path().join("state"))
            .expect("the state");
        file.set_modified(SystemTime::now() - Duration::from_secs(60))
            .expect("made old");
        let page = laptop.page();
        assert_eq!(said_on(&page, "fans:said:boost"), None);
        assert!(find(&page, "fans:stopped").is_some_and(|notice| notice.is_visible()));
    }
}

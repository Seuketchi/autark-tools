//! The clock's window: three pages, Alarm, Timer and Stopwatch. Alarms and the timer are handed to systemd to ring
//! (see `schedule`). The timer, a Pomodoro phase and the stopwatch live in `clock.toml`, which the command line and the
//! Island's Timer page write too: the window watches the file and shows what it says (a Pomodoro phase is the timer, a
//! paused one shows what is left). The laps are the window's own.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::schedule;
use crate::state::{Alarm, DAYS, State, Timer, now, now_ms};

/// `1:05` for 65 seconds, and `1:01:05` from an hour up.
pub fn countdown(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// `01:05.25`, and `1:01:05.25` from an hour up.
pub fn stopwatch(time: Duration) -> String {
    let hundredths = time.subsec_millis() / 10;
    format!("{}.{hundredths:02}", countdown(time.as_secs()))
}

/// How an alarm's days read: "Every day", "Weekdays", "Weekends", or the days themselves.
pub fn days_text(days: &[String]) -> String {
    let has = |wanted: &[&str]| {
        days.len() == wanted.len() && wanted.iter().all(|day| days.iter().any(|d| d == day))
    };
    if days.is_empty() {
        "Once".to_owned()
    } else if days.len() == 7 {
        "Every day".to_owned()
    } else if has(&["Mon", "Tue", "Wed", "Thu", "Fri"]) {
        "Weekdays".to_owned()
    } else if has(&["Sat", "Sun"]) {
        "Weekends".to_owned()
    } else {
        DAYS.iter()
            .filter(|day| days.iter().any(|d| d == *day))
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Default)]
struct Watch {
    started: Option<Instant>,
    before: Duration,
    laps: Vec<Duration>,
}

impl Watch {
    fn elapsed(&self) -> Duration {
        self.before
            + self
                .started
                .map_or(Duration::ZERO, |started| started.elapsed())
    }
}

pub struct Clock {
    pub window: gtk::ApplicationWindow,
    exe: PathBuf,
    state: RefCell<State>,
    stack: gtk::Stack,
    // Alarm
    alarm_list: gtk::Box,
    form: gtk::Revealer,
    hour: gtk::SpinButton,
    minute: gtk::SpinButton,
    /// AM or PM, there with the 12-hour clock (then `hour` is 1 to 12).
    half: gtk::ToggleButton,
    twelve: bool,
    /// The alarm the form is changing; none while it makes a new one.
    editing: Cell<Option<u64>>,
    save_button: gtk::Button,
    label: gtk::Entry,
    day_buttons: Vec<gtk::ToggleButton>,
    problem: gtk::Label,
    // Timer
    set_h: gtk::SpinButton,
    set_m: gtk::SpinButton,
    set_s: gtk::SpinButton,
    timer_setup: gtk::Box,
    timer_running: gtk::Box,
    timer_display: gtk::Label,
    start_timer: gtk::Button,
    // Stopwatch
    watch: RefCell<Watch>,
    watch_display: gtk::Label,
    watch_main: gtk::Button,
    watch_side: gtk::Button,
    laps: gtk::Box,
    /// Counts the ticks, so slower things happen only now and then.
    ticks: Cell<u32>,
    /// The 50 ms tick, there only while the stopwatch or a timer runs (see [`ticking`]).
    ticker: RefCell<Option<glib::SourceId>>,
    /// The clock itself, for the tick to hold weakly.
    me: std::rc::Weak<Self>,
    /// Watches `clock.toml`, so that what the command line or the Island did shows here.
    monitor: RefCell<Option<gio::FileMonitor>>,
}

fn two_digits(spin: &gtk::SpinButton) {
    spin.connect_output(|spin| {
        spin.set_text(&format!("{:02}", spin.value_as_int()));
        glib::Propagation::Stop
    });
}

fn spin(max: f64, value: f64) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(0.0, max, 1.0);
    spin.set_wrap(true);
    spin.set_orientation(gtk::Orientation::Vertical);
    spin.set_value(value);
    spin.set_numeric(true);
    spin.add_css_class("digits");
    two_digits(&spin);
    spin
}

fn button(label: &str, style: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("action");
    button.add_css_class(style);
    // The app sheet's names for the same kinds of button.
    if style == "danger" {
        button.add_css_class("destructive");
    }
    button
}

impl Clock {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Clock")
            .default_width(440)
            .default_height(620)
            .build();
        window.add_css_class("clock");
        autark_common::app::adopt(&window);
        window.add_css_class("app-pane");
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("autark-clock"));

        // Pages and the tabs that choose between them.
        let stack = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(autark_common::motion::millis(autark_common::motion::FAST))
            .build();
        let names = [
            ("alarm", "Alarm"),
            ("timer", "Timer"),
            ("stopwatch", "Stopwatch"),
        ];
        let titles: Vec<&str> = names.iter().map(|(_, title)| *title).collect();
        let tabs = autark_common::app::segmented(&titles);
        // Linen's own rules name the tabs by these.
        tabs.add_css_class("tabs");
        let mut next = tabs.first_child();
        for (name, _) in names {
            let Some(tab) = next.and_then(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            else {
                break;
            };
            tab.add_css_class("tab");
            tab.connect_toggled({
                let stack = stack.clone();
                move |tab| {
                    if tab.is_active() {
                        stack.set_visible_child_name(name);
                    }
                }
            });
            next = tab.next_sibling();
        }
        autark_common::app::Header::new("")
            .maximize(false)
            .class("top")
            .segmented(&tabs)
            .install(&window);

        // Alarm page.
        let alarm_list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        alarm_list.add_css_class("alarms");
        let twelve = autark_common::hours::twelve();
        let hour = spin(23.0, 7.0);
        if twelve {
            hour.set_range(1.0, 12.0);
        }
        let minute = spin(59.0, 0.0);
        let colon = gtk::Label::new(Some(":"));
        colon.add_css_class("colon");
        let half = gtk::ToggleButton::with_label("AM");
        half.add_css_class("half");
        half.set_valign(gtk::Align::Center);
        half.set_tooltip_text(Some("AM or PM"));
        half.connect_toggled(|half| half.set_label(if half.is_active() { "PM" } else { "AM" }));
        half.set_visible(twelve);
        let clock_set = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        clock_set.set_halign(gtk::Align::Center);
        clock_set.append(&hour);
        clock_set.append(&colon);
        clock_set.append(&minute);
        clock_set.append(&half);
        let label = gtk::Entry::builder()
            .placeholder_text("Label (optional)")
            .build();
        label.add_css_class("field");
        let days_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        days_row.set_halign(gtk::Align::Center);
        let day_buttons: Vec<gtk::ToggleButton> = DAYS
            .iter()
            .map(|day| {
                let toggle = gtk::ToggleButton::with_label(&day[..1]);
                toggle.set_tooltip_text(Some(day));
                toggle.add_css_class("day");
                days_row.append(&toggle);
                toggle
            })
            .collect();
        let problem = gtk::Label::builder().wrap(true).visible(false).build();
        problem.add_css_class("problem");
        let save = button("Set alarm", "primary");
        let cancel = button("Cancel", "plain");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&cancel);
        buttons.append(&save);
        let form_box = gtk::Box::new(gtk::Orientation::Vertical, 14);
        form_box.add_css_class("form");
        form_box.add_css_class("app-card");
        for widget in [
            clock_set.upcast_ref::<gtk::Widget>(),
            label.upcast_ref(),
            days_row.upcast_ref(),
            problem.upcast_ref(),
            buttons.upcast_ref(),
        ] {
            form_box.append(widget);
        }
        let form = gtk::Revealer::builder()
            .child(&form_box)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(autark_common::motion::millis(
                autark_common::motion::STANDARD,
            ))
            .build();
        let add = button("New alarm", "primary");
        add.set_halign(gtk::Align::Center);
        let list_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&alarm_list)
            .build();
        let alarm_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        alarm_page.add_css_class("page");
        alarm_page.append(&form);
        alarm_page.append(&list_scroller);
        alarm_page.append(&add);

        // Timer page.
        let (set_h, set_m, set_s) = (spin(23.0, 0.0), spin(59.0, 5.0), spin(59.0, 0.0));
        let timer_digits = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        timer_digits.set_halign(gtk::Align::Center);
        for (n, (spin, unit)) in [(&set_h, "h"), (&set_m, "min"), (&set_s, "s")]
            .into_iter()
            .enumerate()
        {
            if n > 0 {
                let colon = gtk::Label::new(Some(":"));
                colon.add_css_class("colon");
                timer_digits.append(&colon);
            }
            let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
            column.append(spin);
            let caption = gtk::Label::new(Some(unit));
            caption.add_css_class("unit");
            column.append(&caption);
            timer_digits.append(&column);
        }
        let presets = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        presets.set_halign(gtk::Align::Center);
        let start_timer = button("Start", "primary");
        let timer_setup = gtk::Box::new(gtk::Orientation::Vertical, 22);
        timer_setup.set_valign(gtk::Align::Center);
        timer_setup.append(&timer_digits);
        timer_setup.append(&presets);
        timer_setup.append(&start_timer);
        let timer_display = gtk::Label::new(Some("00:00"));
        timer_display.add_css_class("big");
        let cancel_timer = button("Cancel", "plain");
        let timer_running = gtk::Box::new(gtk::Orientation::Vertical, 22);
        timer_running.set_valign(gtk::Align::Center);
        timer_running.set_visible(false);
        timer_running.append(&timer_display);
        timer_running.append(&cancel_timer);
        let timer_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        timer_page.add_css_class("page");
        timer_page.append(&timer_setup);
        timer_page.append(&timer_running);

        // Stopwatch page.
        let watch_display = gtk::Label::new(Some("00:00.00"));
        watch_display.add_css_class("big");
        let watch_side = button("Reset", "plain");
        watch_side.set_sensitive(false);
        let watch_main = button("Start", "primary");
        let watch_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        watch_buttons.set_halign(gtk::Align::Center);
        watch_buttons.append(&watch_side);
        watch_buttons.append(&watch_main);
        let laps = gtk::Box::new(gtk::Orientation::Vertical, 0);
        laps.add_css_class("laps");
        let laps_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&laps)
            .build();
        let watch_page = gtk::Box::new(gtk::Orientation::Vertical, 22);
        watch_page.add_css_class("page");
        watch_page.append(&watch_display);
        watch_page.append(&watch_buttons);
        watch_page.append(&laps_scroller);

        stack.add_named(&alarm_page, Some("alarm"));
        stack.add_named(&timer_page, Some("timer"));
        stack.add_named(&watch_page, Some("stopwatch"));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("app-content");
        content.add_css_class("app-sheet");
        content.set_overflow(gtk::Overflow::Hidden);
        content.append(&stack);
        window.set_child(Some(&content));

        let clock = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            ticker: RefCell::new(None),
            window,
            exe,
            state: RefCell::new(State::load()),
            stack,
            alarm_list,
            form,
            hour,
            minute,
            half,
            twelve,
            editing: Cell::new(None),
            save_button: save.clone(),
            label,
            day_buttons,
            problem,
            set_h,
            set_m,
            set_s,
            timer_setup,
            timer_running,
            timer_display,
            start_timer,
            watch: RefCell::default(),
            watch_display,
            watch_main,
            watch_side,
            laps,
            ticks: Cell::new(0),
            monitor: RefCell::new(None),
        });
        clock.watch_from_state();
        clock.watch_the_file();

        let weak = Rc::downgrade(&clock);
        let on = |button: &gtk::Button, act: fn(&Rc<Clock>)| {
            let weak = weak.clone();
            button.connect_clicked(move |_| {
                if let Some(clock) = weak.upgrade() {
                    act(&clock);
                }
            });
        };
        on(&add, |c| c.open_form());
        on(&cancel, |c| c.form.set_reveal_child(false));
        on(&save, |c| c.save_alarm());
        on(&clock.start_timer, |c| c.begin_timer(None));
        on(&cancel_timer, |c| c.cancel_timer());
        on(&clock.watch_main, |c| c.watch_toggle());
        on(&clock.watch_side, |c| c.watch_side());
        for (name, seconds) in [
            ("1 min", 60),
            ("5 min", 300),
            ("10 min", 600),
            ("30 min", 1800),
        ] {
            let preset = button(name, "plain");
            let weak = weak.clone();
            preset.connect_clicked(move |_| {
                if let Some(clock) = weak.upgrade() {
                    clock.begin_timer(Some(seconds));
                }
            });
            presets.append(&preset);
        }
        for spin in [&clock.set_h, &clock.set_m, &clock.set_s] {
            spin.connect_value_changed({
                let weak = weak.clone();
                move |_| {
                    if let Some(clock) = weak.upgrade() {
                        clock.start_timer.set_sensitive(clock.timer_seconds() > 0);
                    }
                }
            });
        }
        // Escape shuts the new-alarm form, if it's open.
        clock.expire_once_alarms();
        clock.renew_units();
        clock.refresh_alarms();
        clock.sync_timer();
        clock.keep_ticking();
        let keep = clock.clone();
        clock.window.connect_close_request(move |_| {
            let _ = &keep;
            glib::Propagation::Proceed
        });
        clock
    }

    fn save(&self) {
        self.state.borrow().save();
    }

    /// Reads the file again when something else changed it.
    fn watch_the_file(self: &Rc<Self>) {
        let path = crate::state::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(monitor) = gio::File::for_path(&path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(clock) = weak.upgrade() {
                let fresh = State::load();
                // `autark-clock ring` switches a one-time alarm off once it has rung.
                let alarms_changed = fresh.alarms != clock.state.borrow().alarms;
                *clock.state.borrow_mut() = fresh;
                clock.sync_timer();
                clock.watch_from_state();
                if alarms_changed {
                    clock.refresh_alarms();
                }
            }
        });
        *self.monitor.borrow_mut() = Some(monitor);
    }

    // Alarms.

    fn open_form(&self) {
        if let Ok(time) = glib::DateTime::now_local() {
            let next = time.add_minutes(1).unwrap_or(time);
            self.set_form_time(next.hour() as u32, next.minute() as u32);
        }
        self.label.set_text("");
        self.problem.set_visible(false);
        for day in &self.day_buttons {
            day.set_active(false);
        }
        self.editing.set(None);
        self.save_button.set_label("Set alarm");
        self.form.set_reveal_child(true);
    }

    /// Opens the form on an alarm that is there, to change it.
    fn edit_alarm(&self, id: u64) {
        let Some(alarm) = self
            .state
            .borrow()
            .alarms
            .iter()
            .find(|alarm| alarm.id == id)
            .cloned()
        else {
            return;
        };
        self.set_form_time(u32::from(alarm.hour), u32::from(alarm.minute));
        self.label.set_text(&alarm.label);
        self.problem.set_visible(false);
        for (day, toggle) in DAYS.iter().zip(&self.day_buttons) {
            toggle.set_active(alarm.days.iter().any(|d| d == day));
        }
        self.editing.set(Some(id));
        self.save_button.set_label("Save");
        self.form.set_reveal_child(true);
    }

    /// Puts `hour:minute` (0-23) in the form, as the clock setting shows hours.
    fn set_form_time(&self, hour: u32, minute: u32) {
        let (shown, pm) = form_hour(hour, self.twelve);
        self.hour.set_value(f64::from(shown));
        self.half.set_active(pm);
        self.minute.set_value(f64::from(minute));
    }

    /// The hour the form says, 0-23.
    fn chosen_hour(&self) -> u8 {
        day_hour(
            self.hour.value_as_int() as u32,
            self.half.is_active(),
            self.twelve,
        ) as u8
    }

    /// Rewrites the units of alarms made by an older clock, so they too wake the laptop and ring when missed.
    fn renew_units(&self) {
        for alarm in &self.state.borrow().alarms {
            if !schedule::up_to_date(alarm, &self.exe)
                && let Err(error) = schedule::apply(alarm, &self.exe)
            {
                eprintln!("clock: {error}");
            }
        }
    }

    /// Today's date and the minute of the day, as the local clock has them.
    fn local_now() -> Option<((i32, u32, u32), u32)> {
        let time = glib::DateTime::now_local().ok()?;
        Some((
            (time.year(), time.month() as u32, time.day_of_month() as u32),
            (time.hour() * 60 + time.minute()) as u32,
        ))
    }

    fn date_for(hour: u8, minute: u8) -> Option<String> {
        let (today, minutes) = Self::local_now()?;
        let (year, month, day) = schedule::next_date(today, minutes, hour, minute);
        Some(format!("{year:04}-{month:02}-{day:02}"))
    }

    fn save_alarm(self: &Rc<Self>) {
        let days: Vec<String> = DAYS
            .iter()
            .zip(&self.day_buttons)
            .filter(|(_, toggle)| toggle.is_active())
            .map(|(day, _)| (*day).to_owned())
            .collect();
        let (hour, minute) = (self.chosen_hour(), self.minute.value_as_int() as u8);
        let date = if days.is_empty() {
            Self::date_for(hour, minute)
        } else {
            None
        };
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_millis() as u64);
        let alarm = Alarm {
            id: self.editing.get().unwrap_or(millis),
            hour,
            minute,
            days,
            date,
            label: self.label.text().trim().to_owned(),
            enabled: true,
        };
        if let Err(error) = schedule::apply(&alarm, &self.exe) {
            self.problem
                .set_text(&format!("Couldn’t set the alarm: {error}"));
            self.problem.set_visible(true);
            return;
        }
        self.editing.set(None);
        {
            let mut state = self.state.borrow_mut();
            state.alarms.retain(|old| old.id != alarm.id);
            state.alarms.push(alarm);
            state.alarms.sort_by_key(|alarm| (alarm.hour, alarm.minute));
        }
        self.save();
        self.form.set_reveal_child(false);
        self.refresh_alarms();
    }

    /// A one-time alarm whose time has passed has rung: it's turned off, ready to switch on again.
    fn expire_once_alarms(&self) {
        let Some((today, minutes)) = Self::local_now() else {
            return;
        };
        let today = format!("{:04}-{:02}-{:02}", today.0, today.1, today.2);
        let mut changed = false;
        for alarm in self
            .state
            .borrow_mut()
            .alarms
            .iter_mut()
            .filter(|alarm| alarm.enabled && alarm.days.is_empty())
        {
            let past = alarm.date.as_deref().is_some_and(|date| {
                date < today.as_str()
                    || (date == today.as_str()
                        && u32::from(alarm.hour) * 60 + u32::from(alarm.minute) <= minutes)
            });
            if past {
                alarm.enabled = false;
                let _ = schedule::apply(alarm, &self.exe);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    fn refresh_alarms(self: &Rc<Self>) {
        while let Some(child) = self.alarm_list.first_child() {
            self.alarm_list.remove(&child);
        }
        let alarms = self.state.borrow().alarms.clone();
        if alarms.is_empty() {
            let empty = gtk::Label::new(Some("No alarms yet."));
            empty.add_css_class("empty");
            self.alarm_list.append(&empty);
        }
        for alarm in alarms {
            let time = gtk::Label::builder()
                .label(autark_common::hours::hm(
                    u32::from(alarm.hour),
                    u32::from(alarm.minute),
                    self.twelve,
                ))
                .xalign(0.0)
                .build();
            time.add_css_class("alarm-time");
            let label = if alarm.label.is_empty() {
                "Alarm".to_owned()
            } else {
                alarm.label.clone()
            };
            let sub = gtk::Label::builder()
                .label(format!("{label} · {}", days_text(&alarm.days)))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            sub.add_css_class("alarm-sub");
            let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
            text.set_hexpand(true);
            text.append(&time);
            text.append(&sub);
            let switch = gtk::Switch::builder()
                .active(alarm.enabled)
                .valign(gtk::Align::Center)
                .build();
            let change = gtk::Button::from_icon_name("document-edit-symbolic");
            change.add_css_class("flat");
            change.set_tooltip_text(Some("Edit"));
            change.set_valign(gtk::Align::Center);
            let delete = gtk::Button::from_icon_name("user-trash-symbolic");
            delete.add_css_class("trash");
            delete.add_css_class("flat");
            delete.set_tooltip_text(Some("Delete"));
            delete.set_valign(gtk::Align::Center);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("alarm");
            if !alarm.enabled {
                row.add_css_class("off");
            }
            row.append(&text);
            row.append(&switch);
            row.append(&change);
            row.append(&delete);
            self.alarm_list.append(&row);

            let id = alarm.id;
            let weak = Rc::downgrade(self);
            switch.connect_state_set({
                let weak = weak.clone();
                move |_, on| {
                    if let Some(clock) = weak.upgrade() {
                        clock.set_enabled(id, on);
                    }
                    glib::Propagation::Proceed
                }
            });
            change.connect_clicked({
                let weak = weak.clone();
                move |_| {
                    if let Some(clock) = weak.upgrade() {
                        clock.edit_alarm(id);
                    }
                }
            });
            delete.connect_clicked(move |_| {
                if let Some(clock) = weak.upgrade() {
                    let _ = schedule::remove(id);
                    clock
                        .state
                        .borrow_mut()
                        .alarms
                        .retain(|alarm| alarm.id != id);
                    clock.save();
                    clock.refresh_alarms();
                }
            });
        }
    }

    fn set_enabled(self: &Rc<Self>, id: u64, on: bool) {
        let alarm = {
            let mut state = self.state.borrow_mut();
            let Some(alarm) = state.alarms.iter_mut().find(|alarm| alarm.id == id) else {
                return;
            };
            alarm.enabled = on;
            // Switching a one-time alarm back on means its next time.
            if on && alarm.days.is_empty() {
                alarm.date = Self::date_for(alarm.hour, alarm.minute);
            }
            alarm.clone()
        };
        if let Err(error) = schedule::apply(&alarm, &self.exe) {
            eprintln!("clock: {error}");
        }
        self.save();
        // Redraw after the switch has finished moving.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(clock) = weak.upgrade() {
                clock.refresh_alarms();
            }
        });
    }

    // Timer.

    fn timer_seconds(&self) -> u64 {
        (self.set_h.value_as_int() * 3600
            + self.set_m.value_as_int() * 60
            + self.set_s.value_as_int()) as u64
    }

    /// Starts a timer of `seconds`, or of what the three fields say.
    fn begin_timer(&self, seconds: Option<u64>) {
        let seconds = seconds.unwrap_or_else(|| self.timer_seconds());
        if seconds == 0 {
            return;
        }
        match schedule::start_timer(seconds, &self.exe) {
            Ok(timer) => {
                self.state.borrow_mut().timer = Some(timer);
                self.save();
                self.sync_timer();
            }
            Err(error) => {
                self.timer_display
                    .set_text(&format!("Couldn’t start: {error}"));
                self.timer_setup.set_visible(false);
                self.timer_running.set_visible(true);
            }
        }
    }

    fn cancel_timer(&self) {
        {
            let mut state = self.state.borrow_mut();
            if let Some(timer) = state.timer.take()
                && !timer.unit.is_empty()
            {
                schedule::stop_timer(&timer.unit);
            }
            // Cancelling a Pomodoro's phase ends the run.
            state.pomodoro = None;
        }
        self.save();
        self.sync_timer();
    }

    /// Starts the 50 ms tick if something now runs; it stops by itself once nothing does, so an open clock with
    /// nothing running wakes nobody.
    fn keep_ticking(&self) {
        let wanted = ticking(
            self.watch.borrow().started.is_some(),
            self.state.borrow().timer.as_ref(),
        );
        if !wanted || self.ticker.borrow().is_some() {
            return;
        }
        let me = self.me.clone();
        let source = glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some(clock) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            clock.tick();
            if ticking(
                clock.watch.borrow().started.is_some(),
                clock.state.borrow().timer.as_ref(),
            ) {
                return glib::ControlFlow::Continue;
            }
            clock.ticker.borrow_mut().take();
            glib::ControlFlow::Break
        });
        *self.ticker.borrow_mut() = Some(source);
    }

    /// Shows the countdown while one runs, and the fields otherwise.
    fn sync_timer(&self) {
        self.keep_ticking();
        let remaining = self
            .state
            .borrow()
            .timer
            .as_ref()
            .map(|timer: &Timer| (timer.left(now()), timer.paused()));
        match remaining {
            Some((left, true)) => {
                self.timer_display
                    .set_text(&format!("Paused · {}", countdown(left)));
                self.timer_setup.set_visible(false);
                self.timer_running.set_visible(true);
            }
            Some((left, false)) if left > 0 => {
                self.timer_display.set_text(&countdown(left));
                self.timer_setup.set_visible(false);
                self.timer_running.set_visible(true);
            }
            Some((_, false)) => {
                // It has rung; say so for a moment, then clear it.
                self.timer_display.set_text("Time’s up");
                self.timer_setup.set_visible(false);
                self.timer_running.set_visible(true);
            }
            None => {
                self.timer_setup.set_visible(true);
                self.timer_running.set_visible(false);
            }
        }
    }

    // Stopwatch.

    fn watch_toggle(&self) {
        {
            let mut watch = self.watch.borrow_mut();
            match watch.started.take() {
                Some(started) => watch.before += started.elapsed(),
                None => watch.started = Some(Instant::now()),
            }
        }
        {
            let mut state = self.state.borrow_mut();
            let at = now_ms();
            let stopwatch = state.stopwatch.get_or_insert_with(Default::default);
            if stopwatch.running {
                stopwatch.stop(at);
            } else {
                stopwatch.start(at);
            }
        }
        self.save();
        self.sync_watch();
    }

    /// Takes the stopwatch from the state: what the command line or the Island started is shown running here.
    fn watch_from_state(&self) {
        let stopwatch = self.state.borrow().stopwatch.clone();
        {
            let mut watch = self.watch.borrow_mut();
            match stopwatch {
                Some(stopwatch) => {
                    watch.before = Duration::from_millis(stopwatch.elapsed(now_ms()));
                    watch.started = stopwatch.running.then(Instant::now);
                }
                None => *watch = Watch::default(),
            }
        }
        self.sync_watch();
    }

    /// Lap while running, reset while stopped.
    fn watch_side(&self) {
        {
            let mut watch = self.watch.borrow_mut();
            if watch.started.is_some() {
                let at = watch.elapsed();
                watch.laps.push(at);
            } else {
                *watch = Watch::default();
                self.state.borrow_mut().stopwatch = None;
            }
        }
        self.save();
        self.sync_watch();
    }

    fn sync_watch(&self) {
        self.keep_ticking();
        let watch = self.watch.borrow();
        let running = watch.started.is_some();
        self.watch_main
            .set_label(if running { "Stop" } else { "Start" });
        self.watch_main.remove_css_class("primary");
        self.watch_main.remove_css_class("danger");
        self.watch_main
            .add_css_class(if running { "danger" } else { "primary" });
        self.watch_side
            .set_label(if running { "Lap" } else { "Reset" });
        self.watch_side
            .set_sensitive(running || watch.elapsed() > Duration::ZERO);
        self.watch_display.set_text(&stopwatch(watch.elapsed()));
        while let Some(child) = self.laps.first_child() {
            self.laps.remove(&child);
        }
        let mut earlier = Duration::ZERO;
        for (n, lap) in watch
            .laps
            .iter()
            .enumerate()
            .rev()
            .map(|(n, lap)| (n, *lap))
        {
            let before = if n == 0 {
                Duration::ZERO
            } else {
                watch.laps[n - 1]
            };
            let split = lap - before;
            let _ = earlier;
            earlier = lap;
            let name = gtk::Label::builder()
                .label(format!("Lap {}", n + 1))
                .xalign(0.0)
                .hexpand(true)
                .build();
            let split_label = gtk::Label::new(Some(&stopwatch(split)));
            split_label.add_css_class("mono");
            let total = gtk::Label::new(Some(&stopwatch(lap)));
            total.add_css_class("mono");
            total.add_css_class("dim");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            row.add_css_class("lap");
            row.append(&name);
            row.append(&split_label);
            row.append(&total);
            self.laps.append(&row);
        }
    }

    /// About 20 times a second: the stopwatch's numbers, and now and then the timer's.
    fn tick(&self) {
        if self.watch.borrow().started.is_some() {
            self.watch_display
                .set_text(&stopwatch(self.watch.borrow().elapsed()));
        }
        let ticks = self.ticks.get() + 1;
        self.ticks.set(if ticks >= 4 { 0 } else { ticks });
        if ticks >= 4 && self.state.borrow().timer.is_some() {
            self.sync_timer();
            // A little after it rings, the timer is cleared.
            // (Not a paused one, and not a Pomodoro's, whose ring starts the next phase.)
            let over = {
                let state = self.state.borrow();
                state.pomodoro.is_none()
                    && state
                        .timer
                        .as_ref()
                        .is_some_and(|timer| !timer.paused() && now() >= timer.end + 4)
            };
            if over {
                self.state.borrow_mut().timer = None;
                self.save();
                self.sync_timer();
            }
        }
        let _ = &self.stack;
    }
}

/// An hour of the day (0-23) as the form shows it: itself, or 1-12 and whether it's PM.
fn form_hour(hour: u32, twelve: bool) -> (u32, bool) {
    if !twelve {
        return (hour, false);
    }
    let shown = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    (shown, hour >= 12)
}

/// The hour of the day (0-23) the form says.
fn day_hour(shown: u32, pm: bool, twelve: bool) -> u32 {
    if twelve {
        shown % 12 + if pm { 12 } else { 0 }
    } else {
        shown
    }
}

/// Whether the clock has anything to tick for: a running stopwatch shows its hundredths, and a timer that isn't
/// paused counts down (and is cleared a little after it rings).
fn ticking(stopwatch_running: bool, timer: Option<&Timer>) -> bool {
    stopwatch_running || timer.is_some_and(|timer| !timer.paused())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_ticks_only_while_something_runs() {
        assert!(!ticking(false, None), "nothing running: no tick");
        assert!(ticking(true, None), "the stopwatch");
        let running = Timer {
            end: 100,
            total: 60,
            ..Timer::default()
        };
        assert!(ticking(false, Some(&running)));
        let paused = Timer {
            paused_left: Some(30),
            ..running.clone()
        };
        assert!(!ticking(false, Some(&paused)), "a paused timer shows still");
        assert!(ticking(true, Some(&paused)));
    }

    #[test]
    fn the_form_shows_hours_as_the_clock_setting_says_and_reads_them_back() {
        assert_eq!(form_hour(0, true), (12, false));
        assert_eq!(form_hour(7, true), (7, false));
        assert_eq!(form_hour(12, true), (12, true));
        assert_eq!(form_hour(19, true), (7, true));
        assert_eq!(form_hour(19, false), (19, false));
        for hour in 0..24 {
            let (shown, pm) = form_hour(hour, true);
            assert_eq!(day_hour(shown, pm, true), hour);
            assert_eq!(day_hour(hour, false, false), hour);
        }
    }

    #[test]
    fn times_read_as_a_clock_shows_them() {
        assert_eq!(countdown(65), "01:05");
        assert_eq!(countdown(3665), "1:01:05");
        assert_eq!(countdown(0), "00:00");
        assert_eq!(stopwatch(Duration::from_millis(65_250)), "01:05.25");
        assert_eq!(stopwatch(Duration::from_millis(3_665_999)), "1:01:05.99");
    }

    #[test]
    fn days_read_as_people_say_them() {
        let days = |list: &[&str]| list.iter().map(|day| (*day).to_owned()).collect::<Vec<_>>();
        assert_eq!(days_text(&[]), "Once");
        assert_eq!(
            days_text(&days(&["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"])),
            "Every day"
        );
        assert_eq!(
            days_text(&days(&["Fri", "Mon", "Wed", "Thu", "Tue"])),
            "Weekdays"
        );
        assert_eq!(days_text(&days(&["Sun", "Sat"])), "Weekends");
        assert_eq!(days_text(&days(&["Wed", "Mon"])), "Mon, Wed");
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Clock.PaneTest", include_str!("clock.css"));
        let clock = Clock::new(&app);
        clock.window.present();
        check::spin();
        let palette = autark_common::theme::look().palette.clone();
        let header = check::find(&clock.window, "app-header");
        check::pane(
            &clock.window,
            &[clock.stack.upcast_ref()],
            &[&header],
            &palette.surface,
        );
        let seen = check::inks(&clock.window);
        assert!(seen.contains(&"Stopwatch".to_owned()), "{seen:?}");

        // The keyboard shows on every button filled with the accent: a day that is on, and the sheet's accent buttons
        // wherever they are.
        clock.open_form();
        check::spin();
        let day = &clock.day_buttons[0];
        day.set_active(true);
        check::spin();
        check::ringed(&clock.window, day.upcast_ref());
        let button = clock.save_button.upcast_ref::<gtk::Widget>();
        check::ringed(&clock.window, button);
        button.remove_css_class("primary");
        button.add_css_class("suggested-action");
        check::ringed(&clock.window, button);

        // A popover of a window that is not an app's.
        let anchor = gtk::Button::with_label("More");
        let plain = gtk::Window::builder()
            .application(&app)
            .child(&anchor)
            .build();
        plain.present();
        let in_popover = gtk::Button::with_label("Done");
        in_popover.add_css_class("primary");
        let popover = gtk::Popover::builder().child(&in_popover).build();
        popover.set_parent(&anchor);
        popover.popup();
        check::spin();
        check::ringed(&plain, in_popover.upcast_ref());
        popover.unparent();

        let in_dialog = gtk::Button::with_label("Delete");
        in_dialog.add_css_class("suggested-action");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        actions.add_css_class("dialog-action-area");
        actions.append(&in_dialog);
        let dialog = gtk::Window::builder()
            .application(&app)
            .css_classes(["dialog", "alert"])
            .child(&actions)
            .build();
        dialog.present();
        check::spin();
        check::ringed(&dialog, in_dialog.upcast_ref());
    }
}

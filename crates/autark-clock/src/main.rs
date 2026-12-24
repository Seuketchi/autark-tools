//! Clock: alarms, a timer, a Pomodoro and a stopwatch. The window sets them up; systemd's user timers ring them, so they
//! go off with the window shut. `autark-clock ring <label> [alarm <id>|timer|pomodoro]` is what those timers run: it
//! shows a notification and plays the alert, an alarm's until Stop or Snooze (a Pomodoro's goes on to its next phase
//! first).
//!
//! The same things can be done from the command line, which is how the Island's Timer page does them, and the state they
//! leave is the `clock.toml` that the window reads too:
//!
//! ```text
//! autark-clock timer start <seconds> [label]      autark-clock timer pause | resume | cancel
//! autark-clock pomodoro start [focus short long every total]   (minutes; 25 5 15 4 4)
//! autark-clock pomodoro next | cancel             autark-clock stopwatch start | stop | reset
//! ```

#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
mod schedule;
mod state;
mod window;

use state::{Phase, Pomodoro, State, Stopwatch, now, now_ms};

use std::collections::HashMap;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("ring") {
        let label = args.get(1).map_or("Alarm", String::as_str);
        let kind = args.get(2).map_or("alarm", String::as_str);
        if kind == "alarm" {
            let id = args.get(3).and_then(|id| id.parse().ok());
            ring_alarm(label, id);
            return glib::ExitCode::SUCCESS;
        }
        // A Pomodoro goes on to its next phase before the alert, so that the next countdown does not wait for it.
        let body = (kind == "pomodoro").then(pomodoro_rang);
        ring(label, kind, body.as_deref());
        return glib::ExitCode::SUCCESS;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("timer" | "pomodoro" | "stopwatch")
    ) {
        return match parse(&args).and_then(|command| run(command, &mut State::load())) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("autark-clock: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    let app = gtk::Application::builder()
        .application_id("org.autark.Clock")
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("clock.css")));
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        window::Clock::new(app).window.present();
    });
    app.run()
}

/// How long an alarm rings when nobody stops it, and how long a snooze is.
const RING_FOR: Duration = Duration::from_secs(10 * 60);
const SNOOZE_SECONDS: u64 = 10 * 60;

/// Shows a notification that stays, with these actions (key, label), and says its id.
fn notify(bus: &gio::DBusConnection, label: &str, body: &str, actions: &[&str]) -> Option<u32> {
    let hints = HashMap::<&str, glib::Variant>::from([("urgency", 2u8.to_variant())]);
    let args = (
        "Clock",
        0u32,
        "autark-clock",
        label,
        body,
        actions.to_vec(),
        hints,
        0i32,
    )
        .to_variant();
    let sent = bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&args),
        Some(glib::VariantTy::new("(u)").expect("a type")),
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    );
    match sent {
        Ok(reply) => reply.get::<(u32,)>().map(|(id,)| id),
        Err(error) => {
            eprintln!("clock: notification: {error}");
            None
        }
    }
}

/// Says a timer or a Pomodoro phase is up: a notification that stays, and the alert four times, even with interface
/// sounds off. `body` is what the notification says, where the kind does not say it.
fn ring(label: &str, kind: &str, body: Option<&str>) {
    let body = body.unwrap_or(if kind == "timer" {
        "Time’s up"
    } else {
        "Alarm"
    });
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        notify(&bus, label, body, &[]);
    }
    for _ in 0..4 {
        autark_common::audio::play_anyway(autark_common::audio::Effect::Alert);
        std::thread::sleep(Duration::from_millis(1500));
    }
}

/// Rings an alarm until it is stopped or snoozed from its notification, or for [`RING_FOR`] (even with interface sounds
/// off). An alarm that rings late, because the laptop was off or asleep, says it was missed; a one-time alarm is
/// switched off once it has rung.
fn ring_alarm(label: &str, id: Option<u64>) {
    let body = id
        .and_then(alarm_rang)
        .unwrap_or_else(|| "Alarm".to_owned());
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        ring(label, "alarm", Some(&body));
        return;
    };
    let main = glib::MainLoop::new(None, false);
    let chosen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let shown = std::rc::Rc::new(std::cell::Cell::new(None::<u32>));
    #[allow(deprecated)]
    let subscription = bus.signal_subscribe(
        Some("org.freedesktop.Notifications"),
        Some("org.freedesktop.Notifications"),
        None,
        Some("/org/freedesktop/Notifications"),
        None,
        gio::DBusSignalFlags::NONE,
        {
            let (main, chosen, shown) = (main.clone(), chosen.clone(), shown.clone());
            move |_, _, _, _, signal, parameters| {
                let ours = |id: u32| shown.get() == Some(id);
                match signal {
                    "ActionInvoked" => {
                        if let Some((id, key)) = parameters.get::<(u32, String)>()
                            && ours(id)
                        {
                            *chosen.borrow_mut() = key;
                            main.quit();
                        }
                    }
                    "NotificationClosed" => {
                        if let Some((id, _)) = parameters.get::<(u32, u32)>()
                            && ours(id)
                        {
                            main.quit();
                        }
                    }
                    _ => {}
                }
            }
        },
    );
    shown.set(notify(
        &bus,
        label,
        &body,
        &["stop", "Stop", "snooze", "Snooze 10 min"],
    ));
    autark_common::audio::play_anyway(autark_common::audio::Effect::Alert);
    let beat = glib::timeout_add_local(Duration::from_secs(2), || {
        autark_common::audio::play_anyway(autark_common::audio::Effect::Alert);
        glib::ControlFlow::Continue
    });
    glib::timeout_add_local_once(RING_FOR, {
        let main = main.clone();
        move || main.quit()
    });
    main.run();
    beat.remove();
    #[allow(deprecated)]
    bus.signal_unsubscribe(subscription);
    if chosen.borrow().as_str() == "snooze" {
        let started = std::env::current_exe()
            .map_err(|error| error.to_string())
            .and_then(|exe| schedule::start_timer_as(SNOOZE_SECONDS, &exe, label, "alarm"));
        if let Err(error) = started {
            eprintln!("clock: snooze: {error}");
        }
    }
    if let Some(id) = shown.get() {
        let _ = bus.call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "CloseNotification",
            Some(&(id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        );
    }
}

/// The alarm `id` is ringing: what its notification says (late or on time), and a one-time alarm is switched off.
fn alarm_rang(id: u64) -> Option<String> {
    let now = glib::DateTime::now_local().ok()?;
    let today = format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        now.month(),
        now.day_of_month()
    );
    let minutes = (now.hour() * 60 + now.minute()) as u32;
    let mut state = State::load();
    let alarm = state.alarms.iter_mut().find(|alarm| alarm.id == id)?;
    let set = autark_common::hours::hm(
        u32::from(alarm.hour),
        u32::from(alarm.minute),
        autark_common::hours::twelve(),
    );
    let body = if alarm.missed(&today, minutes) {
        format!("Missed alarm: it was set for {set}")
    } else {
        format!("Alarm · {set}")
    };
    if alarm.days.is_empty() && alarm.enabled {
        alarm.enabled = false;
        if let Ok(exe) = std::env::current_exe() {
            let _ = schedule::apply(alarm, &exe);
        }
        state.save();
    }
    Some(body)
}

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    TimerStart(u64, String),
    TimerPause,
    TimerResume,
    TimerCancel,
    PomodoroStart(Pomodoro),
    PomodoroNext,
    PomodoroCancel,
    StopwatchStart,
    StopwatchStop,
    StopwatchReset,
}

/// Reads the words after `autark-clock`.
fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let number = |word: &str| {
        word.parse::<u64>()
            .map_err(|_| format!("`{word}` is not a whole number"))
    };
    match words.as_slice() {
        ["timer", "start", seconds, label @ ..] => {
            let seconds = number(seconds)?;
            if !(1..=86_400).contains(&seconds) {
                return Err("a timer is from 1 second to 24 hours".to_owned());
            }
            let label = label.join(" ");
            let label = if label.trim().is_empty() {
                "Timer".to_owned()
            } else {
                label
            };
            Ok(Command::TimerStart(seconds, label))
        }
        ["timer", "pause"] => Ok(Command::TimerPause),
        ["timer", "resume"] => Ok(Command::TimerResume),
        ["timer", "cancel"] => Ok(Command::TimerCancel),
        ["pomodoro", "start", values @ ..] if values.len() <= 5 => {
            let mut run = [25u64, 5, 15, 4, 4];
            for (at, word) in values.iter().enumerate() {
                run[at] = number(word)?;
            }
            let [focus, short, long, every, total] = run.map(|n| n.min(1000) as u32);
            Ok(Command::PomodoroStart(Pomodoro::with(
                focus, short, long, every, total,
            )))
        }
        ["pomodoro", "next"] => Ok(Command::PomodoroNext),
        ["pomodoro", "cancel"] => Ok(Command::PomodoroCancel),
        ["stopwatch", "start"] => Ok(Command::StopwatchStart),
        ["stopwatch", "stop"] => Ok(Command::StopwatchStop),
        ["stopwatch", "reset"] => Ok(Command::StopwatchReset),
        _ => Err(format!(
            "I don't know `{}`: see the top of main.rs for what it takes",
            words.join(" ")
        )),
    }
}

/// Starts the countdown of the Pomodoro's phase.
fn begin_phase(state: &mut State, exe: &std::path::Path) -> Result<(), String> {
    let run = state.pomodoro.clone().ok_or("no Pomodoro is running")?;
    state.timer = Some(schedule::start_timer_as(
        run.seconds(),
        exe,
        &run.label(),
        "pomodoro",
    )?);
    Ok(())
}

/// Ends the timer that counts now, if one does.
fn stop_counting(state: &mut State) {
    if let Some(timer) = state.timer.take()
        && !timer.unit.is_empty()
    {
        schedule::stop_timer(&timer.unit);
    }
}

/// The Pomodoro goes on to its next phase (and ends after the last one).
fn next_phase(state: &mut State, exe: &std::path::Path) -> Result<(), String> {
    stop_counting(state);
    match state.pomodoro.as_ref().and_then(Pomodoro::next) {
        Some(next) => {
            state.pomodoro = Some(next);
            begin_phase(state, exe)
        }
        None => {
            state.pomodoro = None;
            Ok(())
        }
    }
}

/// Does what was asked, and keeps the state.
fn run(command: Command, state: &mut State) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("my own path: {error}"))?;
    let result = match command {
        Command::TimerStart(seconds, label) => {
            stop_counting(state);
            state.pomodoro = None;
            schedule::start_timer_as(seconds, &exe, &label, "timer").map(|timer| {
                state.timer = Some(timer);
            })
        }
        Command::TimerPause => {
            if let Some(timer) = state.timer.as_mut().filter(|timer| !timer.paused()) {
                let left = timer.left(now());
                schedule::stop_timer(&timer.unit);
                timer.unit.clear();
                timer.paused_left = Some(left.max(1));
            }
            Ok(())
        }
        Command::TimerResume => match state.timer.clone().filter(state::Timer::paused) {
            Some(paused) => {
                let kind = if state.pomodoro.is_some() {
                    "pomodoro"
                } else {
                    "timer"
                };
                schedule::start_timer_as(paused.left(0), &exe, &paused.label, kind).map(
                    |mut timer| {
                        timer.total = paused.total;
                        state.timer = Some(timer);
                    },
                )
            }
            None => Ok(()),
        },
        Command::TimerCancel => {
            stop_counting(state);
            state.pomodoro = None;
            Ok(())
        }
        Command::PomodoroStart(run) => {
            stop_counting(state);
            state.pomodoro = Some(run);
            begin_phase(state, &exe)
        }
        Command::PomodoroNext => next_phase(state, &exe),
        Command::PomodoroCancel => {
            stop_counting(state);
            state.pomodoro = None;
            Ok(())
        }
        Command::StopwatchStart => {
            state
                .stopwatch
                .get_or_insert_with(Stopwatch::default)
                .start(now_ms());
            Ok(())
        }
        Command::StopwatchStop => {
            if let Some(watch) = state.stopwatch.as_mut() {
                watch.stop(now_ms());
            }
            Ok(())
        }
        Command::StopwatchReset => {
            state.stopwatch = None;
            Ok(())
        }
    };
    state.save();
    result
}

/// A Pomodoro phase has rung: goes on to the next one, and says what the notification says. A phase that was cut short
/// (the countdown was cancelled or restarted before it rang) is not moved on twice.
fn pomodoro_rang() -> String {
    let mut state = State::load();
    let due = state
        .timer
        .as_ref()
        .is_some_and(|timer| !timer.paused() && timer.end <= now() + 3);
    let Some(run) = state.pomodoro.clone().filter(|_| due) else {
        return "Time’s up".to_owned();
    };
    let said = match (run.phase, run.next()) {
        (Phase::Focus, None) => "All sessions done".to_owned(),
        (Phase::Focus, Some(_)) => "Time for a break".to_owned(),
        (_, _) => "Back to focus".to_owned(),
    };
    if let Err(error) = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|exe| next_phase(&mut state, &exe))
    {
        eprintln!("clock: the next phase: {error}");
    }
    state.save();
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn the_command_line_says_what_to_do_and_refuses_what_it_does_not_know() {
        assert_eq!(
            parse(&words("timer start 300")),
            Ok(Command::TimerStart(300, "Timer".to_owned()))
        );
        assert_eq!(
            parse(&words("timer start 90 Tea is ready")),
            Ok(Command::TimerStart(90, "Tea is ready".to_owned()))
        );
        assert!(parse(&words("timer start 0")).is_err());
        assert!(parse(&words("timer start ten")).is_err());
        assert!(parse(&words("timer start 999999")).is_err());
        assert_eq!(parse(&words("timer pause")), Ok(Command::TimerPause));
        assert_eq!(parse(&words("timer resume")), Ok(Command::TimerResume));
        assert_eq!(parse(&words("timer cancel")), Ok(Command::TimerCancel));
        assert_eq!(parse(&words("pomodoro next")), Ok(Command::PomodoroNext));
        assert_eq!(
            parse(&words("pomodoro cancel")),
            Ok(Command::PomodoroCancel)
        );
        assert_eq!(
            parse(&words("stopwatch start")),
            Ok(Command::StopwatchStart)
        );
        assert_eq!(parse(&words("stopwatch stop")), Ok(Command::StopwatchStop));
        assert_eq!(
            parse(&words("stopwatch reset")),
            Ok(Command::StopwatchReset)
        );
        assert!(parse(&words("stopwatch lap")).is_err());
        assert!(parse(&words("timer")).is_err());
    }

    #[test]
    fn a_pomodoro_start_takes_its_values_in_order_and_keeps_the_rest_at_the_usual() {
        assert_eq!(
            parse(&words("pomodoro start")),
            Ok(Command::PomodoroStart(Pomodoro::default()))
        );
        assert_eq!(
            parse(&words("pomodoro start 50 10")),
            Ok(Command::PomodoroStart(Pomodoro::with(50, 10, 15, 4, 4)))
        );
        assert_eq!(
            parse(&words("pomodoro start 50 10 30 3 6")),
            Ok(Command::PomodoroStart(Pomodoro::with(50, 10, 30, 3, 6)))
        );
        assert!(parse(&words("pomodoro start 1 2 3 4 5 6")).is_err());
        assert!(parse(&words("pomodoro start x")).is_err());
    }
}

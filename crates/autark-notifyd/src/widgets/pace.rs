//! How fast the widgets read. Each source file has a loop for a pace and owns its timer; the loop that runs is
//! dropped when the pace changes, and none runs while stopped.

use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;

use autark_common::desk::{self, Cover, Rect};
use gtk::glib;

use super::manor::Kind;
use super::settings::Settings;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pace {
    Stopped,
    Slow,
    Full,
}

/// Which sources have a widget to read for.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Wanted {
    pub clock: bool,
    pub battery: bool,
    pub resources: bool,
    pub weather: bool,
    pub manor: bool,
}

pub fn wanted(settings: &Settings, has_location: bool) -> Wanted {
    let on = |kind: &str| settings.on_desktop(kind);
    // The clock's line shows the day's events only when Coming up isn't there to.
    let manor =
        Kind::ALL.iter().any(|kind| on(kind.key())) || (on("clock") && !on(Kind::ComingUp.key()));
    Wanted {
        // The Manor's cards count down by the same time.
        clock: on("clock") || Kind::ALL.iter().any(|kind| on(kind.key())),
        battery: on("battery"),
        resources: on("resources"),
        // Every fetch sends the location.
        weather: on("weather") && settings.weather && has_location,
        manor,
    }
}

/// What is read while edit mode is open.
pub fn for_gallery(wanted: Wanted) -> Wanted {
    // This laptop's own are read for it; the place is sent and the wall read only as the desktop has them.
    Wanted {
        clock: true,
        battery: true,
        resources: true,
        ..wanted
    }
}

/// What lies over the widgets, as last heard.
#[derive(Default)]
pub struct Over {
    /// Where the drawn widgets are on the first screen.
    pub cards: Vec<Rect>,
    /// The windows over that screen's desktop; None until Wayfire has answered, or failed to.
    pub windows: Option<Vec<Rect>>,
    /// logind's `LockedHint`; None until logind has answered, or failed to.
    pub locked: Option<bool>,
    /// Edit mode is open, over all of it.
    pub editing: bool,
}

impl Over {
    /// How fast to read with this over the widgets.
    pub fn pace(&self) -> Pace {
        let (Some(windows), Some(locked)) = (&self.windows, self.locked) else {
            return Pace::Stopped;
        };
        match desk::cover(&self.cards, windows) {
            _ if locked => Pace::Stopped,
            _ if self.editing => Pace::Full,
            Cover::Clear => Pace::Full,
            Cover::InFront => Pace::Slow,
            Cover::Covered => Pace::Stopped,
        }
    }

    /// Whether a window is in front, for the widgets to step back.
    pub fn behind(&self) -> bool {
        !self.editing
            && self
                .windows
                .as_ref()
                .is_some_and(|windows| !windows.is_empty())
    }

    /// Whether a window covers the whole `screen`, as a full-screen one does.
    pub fn full_screen(&self, screen: (i32, i32)) -> bool {
        let all = Rect {
            x: 0,
            y: 0,
            width: screen.0,
            height: screen.1,
        };
        screen != (0, 0) && self.windows.iter().flatten().any(|window| *window == all)
    }

    /// Wayfire answered with `windows`, or could not be asked (None).
    pub fn windows_heard(&mut self, windows: Option<Vec<Rect>>) {
        match windows {
            Some(windows) => self.windows = Some(windows),
            None => {
                self.windows.get_or_insert_default();
            }
        }
    }

    /// Whoever has not answered by now is not waited for.
    pub fn give_up(&mut self) {
        self.windows.get_or_insert_default();
        self.locked.get_or_insert(false);
    }
}

/// The pace of each source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Paces {
    pub clock: Pace,
    pub battery: Pace,
    pub resources: Pace,
    pub weather: Pace,
    pub manor: Pace,
}

/// Each source's pace with the desktop at `pace`: stopped where no widget wants it. Only the battery and the
/// resources read slower: the clock keeps its minute, the weather its half hour and the Manor its watch, so their loops
/// are not restarted by a window in front.
pub fn paces(wanted: Wanted, pace: Pace) -> Paces {
    let at = |wanted, pace| if wanted { pace } else { Pace::Stopped };
    let unslowed = match pace {
        Pace::Slow => Pace::Full,
        pace => pace,
    };
    Paces {
        clock: at(wanted.clock, unslowed),
        battery: at(wanted.battery, pace),
        resources: at(wanted.resources, pace),
        weather: at(wanted.weather, unslowed),
        manor: at(wanted.manor, unslowed),
    }
}

/// Runs one source's loop.
#[derive(Default)]
pub struct Reader {
    /// The pace of the loop that runs, and what ends it when dropped.
    running: RefCell<Option<(Pace, async_channel::Sender<()>)>>,
}

impl Reader {
    /// Leaves the loop running if the pace is the same, else drops it and, unless stopped, starts `read`.
    pub fn obey<F>(&self, pace: Pace, read: impl FnOnce(Pace) -> F)
    where
        F: Future<Output = ()> + 'static,
    {
        let mut running = self.running.borrow_mut();
        if running.as_ref().map_or(Pace::Stopped, |(pace, _)| *pace) == pace {
            return;
        }
        running.take();
        if pace == Pace::Stopped {
            return;
        }
        let (stop, stopped) = async_channel::bounded::<()>(1);
        *running = Some((pace, stop));
        let reading = read(pace);
        glib::spawn_future_local(async move {
            futures_util::future::select(pin!(reading), pin!(stopped.recv())).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    /// A desktop with these widgets on it.
    fn desktop(kinds: &[&str]) -> Settings {
        let mut settings = Settings {
            desktop: true,
            weather: true,
            ..Settings::default()
        };
        settings
            .layout
            .retain(|place| kinds.contains(&place.kind.as_str()));
        settings
    }

    #[test]
    fn a_source_is_read_only_while_its_widget_is_on_the_desktop() {
        let none = Wanted::default();
        assert_eq!(
            wanted(
                &Settings {
                    desktop: false,
                    ..Settings::default()
                },
                true
            ),
            none
        );
        assert_eq!(wanted(&desktop(&[]), true), none);
        assert_eq!(
            wanted(&desktop(&["battery"]), true),
            Wanted {
                battery: true,
                ..none
            }
        );
        assert_eq!(
            wanted(&desktop(&["resources"]), true),
            Wanted {
                resources: true,
                ..none
            }
        );
        assert_eq!(
            wanted(&desktop(&["weather"]), true),
            Wanted {
                weather: true,
                ..none
            }
        );
        assert_eq!(wanted(&desktop(&["note"]), true), none);
        let mut hidden = desktop(&["battery"]);
        hidden.hidden.push("battery".to_owned());
        assert_eq!(wanted(&hidden, true), none);
    }

    /// Every fetch sends the location: only with the switch on and a location set.
    #[test]
    fn weather_is_fetched_only_when_it_is_on_and_there_is_a_location() {
        let mut settings = desktop(&["weather"]);
        assert!(!wanted(&settings, false).weather);
        settings.weather = false;
        assert!(!wanted(&settings, true).weather);
    }

    #[test]
    fn the_manor_is_watched_while_a_manor_widget_shows_or_the_clock_shows_without_coming_up() {
        let manor = |kinds: &[&str]| wanted(&desktop(kinds), false).manor;
        assert!(manor(&["manor-meal"]));
        assert!(manor(&["clock"]));
        assert!(manor(&["clock", "manor-coming-up"]));
        assert!(!manor(&["battery", "note"]));
        // Coming up hidden leaves the clock to show the day's events.
        let mut settings = desktop(&["clock", "manor-coming-up"]);
        settings.hidden.push("manor-coming-up".to_owned());
        assert!(wanted(&settings, false).manor);
    }

    #[test]
    fn the_clock_ticks_for_whatever_says_the_time() {
        assert!(wanted(&desktop(&["clock"]), false).clock);
        assert!(wanted(&desktop(&["manor-coming-up"]), false).clock);
        assert!(!wanted(&desktop(&["battery"]), false).clock);
    }

    fn at(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Two cards, with `windows` over the screen.
    fn over(windows: &[Rect], locked: bool) -> Over {
        Over {
            cards: vec![at(48, 56, 352, 352), at(600, 56, 168, 168)],
            windows: Some(windows.to_vec()),
            locked: Some(locked),
            ..Over::default()
        }
    }

    #[test]
    fn a_window_in_front_slows_the_reading_and_covered_or_locked_stops_it() {
        let beside = at(1000, 500, 400, 400);
        let all = at(0, 0, 1920, 1080);
        assert_eq!(over(&[], false).pace(), Pace::Full);
        assert_eq!(over(&[beside], false).pace(), Pace::Slow);
        assert_eq!(over(&[all], false).pace(), Pace::Stopped);
        assert_eq!(over(&[], true).pace(), Pace::Stopped);
        assert_eq!(over(&[beside], true).pace(), Pace::Stopped);
        // Nothing drawn yet: a window is in front, and what a card waits for is still read.
        let none = Over {
            windows: Some(vec![all]),
            locked: Some(false),
            ..Over::default()
        };
        assert_eq!(none.pace(), Pace::Slow);
    }

    /// A start under a window or a lock must not send the place before it is known.
    #[test]
    fn nothing_is_read_until_wayfire_and_logind_have_answered_or_failed() {
        let mut heard = Over::default();
        assert_eq!(heard.pace(), Pace::Stopped);
        heard.windows_heard(Some(Vec::new()));
        assert_eq!(heard.pace(), Pace::Stopped);
        heard.locked = Some(false);
        assert_eq!(heard.pace(), Pace::Full);
        // A failure ends the wait, and leaves what was known.
        let mut failed = Over {
            locked: Some(false),
            ..Over::default()
        };
        failed.windows_heard(None);
        assert_eq!(failed.pace(), Pace::Full);
        let mut covered = over(&[at(0, 0, 1920, 1080)], false);
        covered.windows_heard(None);
        assert_eq!(covered.pace(), Pace::Stopped);
        let mut silent = Over::default();
        silent.give_up();
        assert_eq!(silent.pace(), Pace::Full);
        let mut locked = Over {
            locked: Some(true),
            ..Over::default()
        };
        locked.give_up();
        assert_eq!(locked.pace(), Pace::Stopped);
    }

    #[test]
    fn the_widgets_step_back_behind_any_window() {
        assert!(!over(&[], false).behind());
        assert!(!over(&[], true).behind());
        assert!(over(&[at(1000, 500, 400, 400)], false).behind());
        assert!(over(&[at(0, 0, 1920, 1080)], false).behind());
    }

    /// Edit mode lies over everything: its cards are read whatever lies under it.
    #[test]
    fn in_edit_mode_everything_shows_but_for_a_lock() {
        let mut covered = over(&[at(0, 0, 1920, 1080)], false);
        covered.editing = true;
        assert_eq!(covered.pace(), Pace::Full);
        assert!(!covered.behind());
        let mut locked = over(&[], true);
        locked.editing = true;
        assert_eq!(locked.pace(), Pace::Stopped);
    }

    /// The gallery shows this laptop's own figures. It never has the place sent, or the wall read.
    /// Nothing under a full-screen window is seen, edit mode's layer neither.
    #[test]
    fn a_window_over_the_whole_screen_is_told_from_the_rest() {
        let screen = (1920, 1080);
        let heard = |windows: &[Rect]| over(windows, false).full_screen(screen);
        assert!(heard(&[at(100, 100, 600, 400), at(0, 0, 1920, 1080)]));
        // A maximised one leaves the bar's strip.
        assert!(!heard(&[at(0, 32, 1920, 1048)]));
        assert!(!heard(&[]));
        // Before either is known.
        assert!(!over(&[at(0, 0, 1920, 1080)], false).full_screen((0, 0)));
        assert!(!Over::default().full_screen(screen));
    }

    #[test]
    fn edit_mode_reads_this_laptop_for_its_gallery_and_no_more_of_the_rest() {
        let off = wanted(&desktop(&[]), true);
        assert_eq!(
            for_gallery(off),
            Wanted {
                clock: true,
                battery: true,
                resources: true,
                ..Wanted::default()
            }
        );
        let on = wanted(&desktop(&["weather", "manor-meal"]), true);
        assert!(for_gallery(on).weather && for_gallery(on).manor);
    }

    /// The clock keeps its minute, the weather its half hour and the Manor its watch: a window in front restarts
    /// none of them.
    #[test]
    fn only_the_battery_and_the_resources_read_slower() {
        let all = Wanted {
            clock: true,
            battery: true,
            resources: true,
            weather: true,
            manor: true,
        };
        let every = |pace| Paces {
            clock: pace,
            battery: pace,
            resources: pace,
            weather: pace,
            manor: pace,
        };
        assert_eq!(paces(all, Pace::Full), every(Pace::Full));
        assert_eq!(
            paces(all, Pace::Slow),
            Paces {
                battery: Pace::Slow,
                resources: Pace::Slow,
                ..every(Pace::Full)
            }
        );
        assert_eq!(paces(all, Pace::Stopped), every(Pace::Stopped));
        assert_eq!(paces(Wanted::default(), Pace::Full), every(Pace::Stopped));
    }

    /// Says when it is dropped.
    struct Loop(Rc<RefCell<Vec<String>>>, Pace);

    impl Drop for Loop {
        fn drop(&mut self) {
            self.0.borrow_mut().push(format!("end {:?}", self.1));
        }
    }

    #[test]
    fn a_change_of_pace_ends_the_loop_and_starts_one_and_stopped_runs_none() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let said = Rc::new(RefCell::new(Vec::new()));
                let reader = Reader::default();
                let obey = |pace| {
                    let heard = said.clone();
                    reader.obey(pace, move |pace| {
                        heard.borrow_mut().push(format!("start {pace:?}"));
                        let running = Loop(heard.clone(), pace);
                        async move {
                            std::future::pending::<()>().await;
                            drop(running);
                        }
                    });
                    while context.iteration(false) {}
                    std::mem::take(&mut *said.borrow_mut())
                };
                assert!(obey(Pace::Stopped).is_empty());
                assert_eq!(obey(Pace::Full), ["start Full"]);
                assert!(obey(Pace::Full).is_empty());
                assert_eq!(obey(Pace::Slow), ["start Slow", "end Full"]);
                assert_eq!(obey(Pace::Stopped), ["end Slow"]);
                assert_eq!(obey(Pace::Full), ["start Full"]);
            })
            .unwrap();
    }
}

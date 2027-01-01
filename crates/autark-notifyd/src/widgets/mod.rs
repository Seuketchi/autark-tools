//! Widgets on the desktop. Here is what they share: the settings, and each source, read at the pace its widgets
//! need and not at all otherwise.

mod battery;
mod clock;
mod desktop;
mod edit;
mod frame;
mod glass;
mod grid;
mod manor;
mod menu;
mod note;
mod pace;
mod resources;
mod settings;
mod weather;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime};

use autark_common::desk::{self, Rect};
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;

use crate::config::{self, Location, Notifyd};
use crate::shared::Shared;
pub use desktop::window as desktop;
pub use edit::open as edit;
use glass::Glass;
use grid::Place;
use pace::{Over, Pace, Reader};
use settings::{Keeper, Kept, Settings};

/// Every widget's stylesheet, one for each part.
pub const CSS: &str = concat!(
    include_str!("css/desktop.css"),
    include_str!("css/clock.css"),
    include_str!("css/weather.css"),
    include_str!("css/battery.css"),
    include_str!("css/resources.css"),
    include_str!("css/note.css"),
    include_str!("css/manor.css"),
    include_str!("css/coming_up.css"),
    include_str!("css/chores.css"),
    include_str!("css/fridge.css"),
    include_str!("css/power.css"),
    include_str!("css/meal.css"),
    include_str!("css/groceries.css"),
    include_str!("css/edit.css"),
    include_str!("css/drag.css"),
    include_str!("css/menu.css"),
);

/// The look with a window in front, for a picture of it with no window there.
const BEHIND: &str = "AUTARK_WIDGETS_BEHIND";

#[derive(Default)]
struct Readers {
    /// Hears what lies over the widgets.
    over: Reader,
    clock: Reader,
    battery: Reader,
    resources: Reader,
    weather: Reader,
    manor: Reader,
}

pub struct Sources {
    now: Shared<glib::DateTime>,
    /// None until read.
    batteries: Shared<battery::Read>,
    feed: Shared<resources::Feed>,
    note: Rc<note::Source>,
    weather: Shared<Option<weather::Weather>>,
    manor: manor::Feed,
    settings: Shared<Settings>,
    location: WeatherAt,
    /// Kept across pauses, so that switching the widgets off and on does not fetch again.
    weather_fetched: Rc<Cell<Option<SystemTime>>>,
    /// What lies over the widgets, which sets how fast they are read.
    over: RefCell<Over>,
    /// Whether a window is in front of them.
    behind: Shared<bool>,
    /// Edit mode is open.
    editing: Shared<bool>,
    /// The session is locked.
    locked: Shared<bool>,
    /// Where the widgets are drawn, and on what glass: the desktop's and edit mode's alike.
    stage: Shared<desktop::Stage>,
    glass: Glass,
    /// The choices' file, read and written in turn.
    choices: async_channel::Sender<Job<Kept>>,
    keeper: Keeper,
    /// The last choice did not reach `widgets.toml`.
    unsaved: Shared<bool>,
    readers: Readers,
    me: Weak<Self>,
    _watch: RefCell<Option<autark_common::watch::Watch>>,
    _config: RefCell<Option<autark_common::watch::Watch>>,
}

/// Where the weather is asked for, as `notifyd.toml` has it now.
struct WeatherAt(RefCell<Option<Location>>);

impl WeatherAt {
    fn is_some(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// The place now. A copy: it can change while the daemon runs. Named for what clock.rs and weather.rs call.
    fn as_ref(&self) -> Option<Location> {
        self.0.borrow().clone()
    }
}

impl Sources {
    pub fn new(config: &Notifyd) -> Rc<Self> {
        settings::upgrade();
        let (choices, chosen) = async_channel::unbounded();
        let sources = Rc::new_cyclic(|me| Self {
            now: clock::source(),
            batteries: Shared::new(None),
            feed: Shared::new(resources::Feed::Waiting),
            note: note::Source::new(config.note.clone()),
            weather: Shared::new(None),
            manor: Shared::new(None),
            settings: Shared::new(Settings::load()),
            location: WeatherAt(RefCell::new(config.weather.clone())),
            weather_fetched: Rc::default(),
            over: RefCell::default(),
            behind: Shared::new(std::env::var_os(BEHIND).is_some()),
            editing: Shared::new(false),
            locked: Shared::new(false),
            stage: Shared::new(desktop::Stage::default()),
            glass: Glass::default(),
            choices: choices.clone(),
            keeper: Keeper::default(),
            unsaved: Shared::new(false),
            readers: Readers::default(),
            me: me.clone(),
            _watch: RefCell::default(),
            _config: RefCell::default(),
        });
        let me = sources.me.clone();
        *sources._config.borrow_mut() = Some(config::follow_weather(
            autark_common::config::paths("notifyd"),
            config.weather.clone(),
            move |to| {
                if let Some(sources) = me.upgrade() {
                    sources.move_weather(to);
                }
            },
        ));
        let me = sources.me.clone();
        glib::spawn_future_local(in_turn(chosen, move |kept| {
            if let Some(sources) = me.upgrade() {
                sources.took(kept);
            }
        }));
        let keeper = sources.keeper.clone();
        *sources._watch.borrow_mut() = Some(autark_common::watch::files(
            &[settings::file()],
            move || {
                let keeper = keeper.clone();
                // The other end is gone only with the daemon.
                let _ = choices.try_send(Box::new(move || keeper.look(&settings::file())));
            },
        ));
        frame::install_icons();
        sources.read();
        sources
    }

    /// What a read or a write of `widgets.toml` brought back.
    fn took(&self, kept: Kept) {
        if self.unsaved.get() != kept.unsaved {
            self.unsaved.set(kept.unsaved);
        }
        if let Some(settings) = kept.show
            && settings != self.settings.get()
        {
            self.apply(settings);
        }
    }

    /// The note, read again while it is out: else nothing of it is shown.
    fn reread_note(&self) {
        if self.settings.with(|settings| settings.on_desktop("note")) {
            self.note.reload();
        }
    }

    fn apply(&self, settings: Settings) {
        self.settings.set(settings);
        self.reread_note();
        self.read();
    }

    /// What was read is of the old place: the new one is asked for at once, or as soon as the widgets show.
    fn move_weather(&self, to: Option<Location>) {
        self.location.0.replace(to);
        self.weather.set(None);
        self.weather_fetched.set(None);
        self.readers
            .weather
            .obey(Pace::Stopped, |_| std::future::ready(()));
        // The card also says whether there is a place at all: it is drawn again.
        self.apply(self.settings.get());
    }

    /// Edit mode has opened or closed. The note is looked for again at both.
    fn set_editing(&self, on: bool) {
        self.reread_note();
        self.look_over(|over| over.editing = on);
    }

    /// The desktop has drawn its widgets at these places.
    fn cards_drawn(&self, cards: Vec<Rect>) {
        self.look_over(|over| over.cards = cards);
    }

    /// Takes in what now lies over the widgets: they step back or come forward, and are read accordingly.
    fn look_over(&self, change: impl FnOnce(&mut Over)) {
        change(&mut self.over.borrow_mut());
        let editing = {
            let mut over = self.over.borrow_mut();
            // Edit mode does not outlast a lock, or a full-screen window over it.
            over.editing &= over.locked != Some(true) && !over.full_screen(self.stage.get().screen);
            over.editing
        };
        if self.editing.get() != editing {
            self.editing.set(editing);
            if !editing && self.unsaved.get() {
                self.save_again();
            }
        }
        let locked = self.over.borrow().locked == Some(true);
        if self.locked.get() != locked {
            self.locked.set(locked);
        }
        let behind = self.over.borrow().behind() || std::env::var_os(BEHIND).is_some();
        if self.behind.get() != behind {
            self.behind.set(behind);
        }
        self.read();
    }

    /// Tries a choice that could not be saved once more, off the main loop as the first time.
    fn save_again(&self) {
        let (keeper, shown) = (self.keeper.clone(), self.settings.get());
        // The other end is gone only with the daemon.
        let _ = self
            .choices
            .try_send(Box::new(move || keeper.retry(&settings::file(), shown)));
    }

    /// Sets each source to the pace its widgets need, under what lies over them.
    fn read(&self) {
        let desktop = self.settings.with(|settings| settings.desktop);
        // With the widgets off nobody is asked what lies over them, and what was last heard goes stale.
        if !desktop {
            let mut over = self.over.borrow_mut();
            over.windows = None;
            over.locked = None;
        }
        let me = self.me.clone();
        let listening = if desktop { Pace::Full } else { Pace::Stopped };
        self.readers.over.obey(listening, |_| listen(me));
        let mut wanted = self
            .settings
            .with(|settings| pace::wanted(settings, self.location.is_some()));
        if self.over.borrow().editing {
            wanted = pace::for_gallery(wanted);
        }
        let paces = pace::paces(wanted, self.over.borrow().pace());
        self.readers
            .clock
            .obey(paces.clock, |_| clock::read(self.now.clone()));
        self.readers.battery.obey(paces.battery, |pace| {
            battery::follow(self.batteries.clone(), pace)
        });
        self.readers.resources.obey(paces.resources, |pace| {
            resources::follow(self.feed.clone(), pace)
        });
        self.readers.weather.obey(paces.weather, |_| {
            weather::read(
                self.weather.clone(),
                self.location.as_ref(),
                self.weather_fetched.clone(),
            )
        });
        self.readers
            .manor
            .obey(paces.manor, |_| manor::follow(self.manor.clone()));
    }

    /// The card of the widget at `place`; none for one this version does not know.
    fn card(&self, place: &Place) -> Option<gtk::Widget> {
        let size = place.size;
        let card = match place.kind.as_str() {
            "clock" => clock::card(self, size),
            "weather" => weather::card(self, size),
            "battery" => battery::card(self, size),
            "resources" => resources::card(self, size),
            "note" => note::card(self, size),
            key => {
                let kind = manor::Kind::ALL
                    .into_iter()
                    .find(|kind| kind.key() == key)?;
                manor::card(self, size, kind)
            }
        };
        Some(card.upcast())
    }

    /// A choice made on the desktop: applied at once, then written down off the main loop, so that a disk that does
    /// not answer holds neither the widgets nor the keyboard edit mode has. Says what `change` did.
    fn change_settings<T>(&self, change: impl Fn(&mut Settings) -> T + Send + 'static) -> T {
        let shown = self.settings.get();
        let mut settings = shown.clone();
        let made = change(&mut settings);
        self.settings.set(settings);
        self.reread_note();
        self.read();
        let keeper = self.keeper.clone();
        // The other end is gone only with the daemon.
        let _ = self.choices.try_send(Box::new(move || {
            keeper.change(&settings::file(), shown, |settings| {
                change(settings);
            })
        }));
        made
    }
}

/// Something to be done off the main loop, and what it made.
type Job<T> = Box<dyn FnOnce() -> T + Send>;

/// Runs each of `jobs` off the main loop, one after another, and hands `took` what the last one waiting made: what an
/// earlier one made would put back what has been chosen since.
async fn in_turn<T: Send + 'static>(
    jobs: async_channel::Receiver<Job<T>>,
    mut took: impl FnMut(T),
) {
    while let Ok(job) = jobs.recv().await {
        match gtk::gio::spawn_blocking(job).await {
            Ok(made) if jobs.is_empty() => took(made),
            Ok(_) => {}
            Err(_) => {
                eprintln!("notifyd: widgets: a read or write off the main loop failed")
            }
        }
    }
}

/// The longest the widgets wait, unread, to hear what lies over them.
const UNHEARD: Duration = Duration::from_secs(1);
/// The first wait before logind is asked again, doubling up to `LONGEST`.
const AGAIN: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);

/// Hears from Wayfire which windows lie over the desktop, and from logind whether the session is locked, until
/// dropped. A screen switched off with no lock (autark-power's `lock_after = -1`) is not heard of: neither Wayfire's
/// IPC nor logind says so, and the widgets go on being read.
async fn listen(sources: Weak<Sources>) {
    let unheard = async {
        glib::timeout_future(UNHEARD).await;
        if let Some(sources) = sources.upgrade() {
            sources.look_over(Over::give_up);
        }
    };
    futures_util::future::join3(follow_windows(&sources), follow_lock(&sources), unheard).await;
}

/// Takes in the windows over the desktop each time they may have changed (see `desk::follow`).
async fn follow_windows(sources: &Weak<Sources>) {
    let (tell, told) = async_channel::unbounded();
    let follower = desk::follow(desk::socket, desk::Waits::default(), move |windows| {
        let _ = tell.send_blocking(windows);
    });
    // Stops following when this is dropped.
    let _follower = match follower {
        Ok(follower) => follower,
        Err(err) => {
            eprintln!("notifyd: which windows lie over the widgets: {err}");
            return;
        }
    };
    while let Ok(windows) = told.recv().await {
        let Some(sources) = sources.upgrade() else {
            return;
        };
        sources.look_over(|over| over.windows_heard(windows));
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn get_session(&self, session_id: &str) -> zbus::Result<zbus::OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

/// Follows the session's `LockedHint`, which the lock screen sets, for good: what fails or goes is asked again.
async fn follow_lock(sources: &Weak<Sources>) {
    let mut wait = AGAIN;
    let mut said = false;
    loop {
        let mut heard = false;
        if let Err(err) = hear_lock(sources, &mut heard).await
            && !said
        {
            eprintln!("notifyd: whether the session is locked: {err}");
            said = true;
        }
        if heard {
            (wait, said) = (AGAIN, false);
        }
        let Some(sources) = sources.upgrade() else {
            return;
        };
        // A lock heard of before no longer holds: widgets left asleep on it would stay so.
        sources.look_over(|over| over.locked = Some(false));
        drop(sources);
        glib::timeout_future(wait).await;
        wait = (wait * 2).min(LONGEST);
    }
}

/// One connection's worth of `LockedHint`, until it ends or logind changes hands. `heard` says it did answer.
async fn hear_lock(sources: &Weak<Sources>, heard: &mut bool) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    // The user's session on the screen, for a service of the user's, which is in none itself.
    let path = ManagerProxy::new(&connection)
        .await?
        .get_session("auto")
        .await?;
    let session = SessionProxy::builder(&connection)
        .path(path)
        .build()
        .await?;
    let owners = session.inner().receive_owner_changed().await?;
    // Says what it is now, then each change.
    let changes = session.receive_locked_hint_changed().await;
    let mut events = futures_util::stream::select(changes.map(Some), owners.map(|_| None));
    while let Some(Some(change)) = events.next().await {
        let locked = change.get().await?;
        *heard = true;
        let Some(sources) = sources.upgrade() else {
            break;
        };
        sources.look_over(|over| over.locked = Some(locked));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    #[test]
    fn choices_are_made_in_turn_off_this_thread_and_only_the_last_one_waiting_is_taken() {
        let (ask, asked) = async_channel::unbounded::<Job<u32>>();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let here = thread::current().id();
        for n in 1..=3 {
            let ran = ran.clone();
            ask.try_send(Box::new(move || {
                ran.lock()
                    .unwrap()
                    .push((n, thread::current().id() != here));
                // One that fails does not end the turns.
                assert_ne!(n, 2, "a job that fails");
                n
            }))
            .unwrap();
        }
        ask.close();
        let mut taken = Vec::new();
        glib::MainContext::new().block_on(in_turn(asked, |n| taken.push(n)));
        assert_eq!(*ran.lock().unwrap(), [(1, true), (2, true), (3, true)]);
        assert_eq!(taken, [3]);
    }
}

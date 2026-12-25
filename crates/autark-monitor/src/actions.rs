//! The toolbar's Quit, Force quit…, Details and ⋯, what each of them does, and when it is off.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use autark_common::stats::App;
use gtk::prelude::*;

use crate::stats::model::Pick;
use crate::window::{View, lists_apps, picked_app};

/// What the window lends the actions.
// The last two are for the questions and the list's chips.
#[allow(dead_code)]
pub struct Host {
    pub app: gtk::Application,
    /// The window a question hangs on, while it is open.
    pub window: Box<dyn Fn() -> Option<gtk::Window>>,
    /// The apps of the latest reading.
    pub apps: Rc<dyn Fn() -> Vec<App>>,
    /// Whether an app has been busy for long.
    pub flagged: Rc<dyn Fn(&str) -> bool>,
    /// Opens Details of the picked app, or closes it.
    pub details: Box<dyn Fn()>,
    /// Whether the figures are old or missing: nothing is to be ended then.
    pub figures_old: Rc<dyn Fn() -> bool>,
    /// Shows the latest again.
    pub changed: Rc<dyn Fn()>,
}

/// Which buttons there are, and which of them are on.
#[derive(Debug, PartialEq)]
pub struct Sensitivity {
    /// Whether the page lists apps: where it doesn't, only ⋯ is there.
    pub listed: bool,
    pub quit: bool,
    pub force_quit: bool,
    pub details: bool,
    pub menu: bool,
}

pub fn sensitivity(view: &View) -> Sensitivity {
    let listed = lists_apps(view.page);
    let picked = view.pick.and_then(picked_app);
    let app = view
        .snapshot
        .zip(picked)
        .and_then(|(snapshot, id)| snapshot.apps.iter().find(|app| app.id == id))
        .filter(|_| listed);
    let current = view.snapshot.is_some() && !view.stale;
    // The window it opens ends an app, not one process of it.
    let offered = matches!(view.pick, Some(Pick::App(_)))
        && app
            .is_some_and(|app| !crate::force_quit::quittable(std::slice::from_ref(app)).is_empty());
    Sensitivity {
        listed,
        // Quitting one app at once comes with the questions.
        quit: false,
        force_quit: current && offered,
        // Old figures can still be read.
        details: app.is_some(),
        menu: current,
    }
}

/// The force-quit window, with the picked app's row selected.
pub fn open_force_quit(host: &Host, pick: Option<&Pick>) {
    let apps = crate::force_quit::quittable(&(host.apps)());
    let window = (host.window)();
    let flagged = host.flagged.clone();
    crate::force_quit::dialog(
        &host.app,
        window.as_ref(),
        apps,
        move |id| flagged(id),
        pick.and_then(picked_app),
    );
}

/// The Quit apps window.
pub fn open_quit_apps(host: &Host) {
    let window = (host.window)();
    crate::quit_apps::dialog(&host.app, window.as_ref(), host.apps.clone());
}

pub struct Actions {
    root: gtk::Box,
    quit: gtk::Button,
    force_quit: gtk::Button,
    details: gtk::Button,
    more: gtk::Button,
    pick: Rc<RefCell<Option<Pick>>>,
}

impl Actions {
    pub fn new(host: Host) -> Self {
        let host = Rc::new(host);
        let quit = gtk::Button::with_label("Quit");
        let force_quit = gtk::Button::with_label("Force quit…");
        force_quit.set_tooltip_text(Some("Force quit an app (Ctrl+Alt+Esc)"));
        let details = gtk::Button::with_label("Details");
        let more = gtk::Button::from_icon_name("view-more-horizontal-symbolic");
        more.set_tooltip_text(Some("More"));
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.set_valign(gtk::Align::Center);
        // Linen styles these buttons, and not the window's own beside them.
        root.add_css_class("actions");
        for button in [&quit, &force_quit, &details, &more] {
            root.append(button);
        }
        let pick: Rc<RefCell<Option<Pick>>> = Rc::default();
        let (lent, picked) = (host.clone(), pick.clone());
        force_quit.connect_clicked(move |_| {
            let pick = picked.borrow().clone();
            open_force_quit(&lent, pick.as_ref());
        });
        let lent = host.clone();
        details.connect_clicked(move |_| (lent.details)());
        more.connect_clicked(move |_| open_quit_apps(&host));
        Self {
            root,
            quit,
            force_quit,
            details,
            more,
            pick,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        self.pick.replace(view.pick.cloned());
        let on = sensitivity(view);
        for (button, sensitive) in [
            (&self.quit, on.quit),
            (&self.force_quit, on.force_quit),
            (&self.details, on.details),
        ] {
            button.set_visible(on.listed);
            button.set_sensitive(sensitive);
        }
        self.more.set_sensitive(on.menu);
        // Held down while Details has the sheet.
        if view.details {
            self.details.add_css_class("held");
        } else {
            self.details.remove_css_class("held");
        }
    }

    /// A row's menu, at `x`, `y` on `widget`. There is none yet.
    pub fn context(&self, _pick: &Pick, _widget: &gtk::Widget, _x: f64, _y: f64) {}

    /// The apps that were asked to quit, and when. None is asked from here yet.
    pub fn quitting(&self) -> HashMap<String, Instant> {
        HashMap::new()
    }
}

#[cfg(test)]
mod tests {
    use autark_common::stats::Snapshot;

    use super::*;
    use crate::stats::Event;
    use crate::stats::model::Page;
    use crate::window::State;

    const LAUNCHED: &str =
        "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-kiln-0a1b2c3d.scope";
    /// A part of the desktop, which is never force quit.
    const PART: &str =
        "user.slice/user-1000.slice/user@1000.service/session.slice/autark-bar.service";

    fn live() -> State {
        let mut state = State::default();
        let app = |id: &str, name: &str| App {
            id: id.into(),
            name: name.into(),
            cgroups: vec![id.into()],
            ..App::default()
        };
        state.receive(Event::Snapshot(Box::new(Snapshot {
            apps: vec![app(LAUNCHED, "Kiln"), app(PART, "Menu bar")],
            ..Snapshot::default()
        })));
        state
    }

    fn pick(state: &mut State, id: &str) {
        state.picked = Some(Pick::App(id.into()));
    }

    /// Quit, Force quit…, Details and ⋯.
    fn on(state: &State) -> [bool; 4] {
        let on = sensitivity(&View::of(state));
        [on.quit, on.force_quit, on.details, on.menu]
    }

    #[test]
    fn with_no_figures_every_button_is_off() {
        let mut state = State::default();
        pick(&mut state, LAUNCHED);
        assert_eq!(on(&state), [false; 4]);
        state.receive(Event::Unavailable("no service".into()));
        assert_eq!(on(&state), [false; 4]);
    }

    #[test]
    fn a_picked_app_can_be_force_quit_and_read() {
        let mut state = live();
        assert_eq!(on(&state), [false, false, false, true]);
        pick(&mut state, LAUNCHED);
        // Quitting one app at once comes with the questions.
        assert_eq!(on(&state), [false, true, true, true]);
    }

    #[test]
    fn force_quit_is_only_for_what_its_window_offers() {
        let mut state = live();
        pick(&mut state, PART);
        assert_eq!(on(&state), [false, false, true, true]);
        pick(&mut state, "gone");
        assert_eq!(on(&state), [false, false, false, true]);
        state.picked = Some(Pick::Background);
        assert_eq!(on(&state), [false, false, false, true]);
        state.picked = Some(Pick::Process {
            app: LAUNCHED.into(),
            pid: 9_000_001,
            start: 1,
        });
        assert_eq!(on(&state), [false, false, true, true]);
    }

    #[test]
    fn on_old_figures_only_details_stays_on() {
        let mut state = live();
        pick(&mut state, LAUNCHED);
        state.receive(Event::Unavailable("it stopped".into()));
        assert_eq!(on(&state), [false, false, true, false]);
    }

    #[test]
    fn where_no_apps_are_listed_their_buttons_are_left_out() {
        let mut state = live();
        for (page, listed) in [
            (Page::Processor, true),
            (Page::Memory, true),
            (Page::Network, false),
            (Page::Ports, false),
        ] {
            state.show_page(page);
            assert_eq!(sensitivity(&View::of(&state)).listed, listed, "{page:?}");
        }
        pick(&mut state, LAUNCHED);
        assert_eq!(on(&state), [false, false, false, true]);
    }
}

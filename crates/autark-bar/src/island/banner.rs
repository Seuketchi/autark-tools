//! The Island's banners: a notification that `autark-notifyd` hands over (the `Banner` signal of `org.autark.Notifications1`,
//! sent while the Island is on the bus) shown as a wide strip that grows out of the notch, with the app's icon, the summary,
//! the body in two lines and the action buttons. A click on the words opens the notification, a button runs its action,
//! Escape or a swipe puts the banner away (the notification stays in the centre), and the pointer on it holds it.
//!
//! [`Queue`] is the decisions and holds no widgets and no clock: the time comes in with each call, and [`Queue::deadline`]
//! says when [`Queue::tick`] is next needed. Banners that arrive close together wait their turn and the one shown says how
//! many ("+2"); one with the id of a banner already there replaces it; a critical one (or one that asked for no expiry) stays
//! until it is dismissed. While the queue is [blocked](Queue::set_blocked) (the card is open, or a full-screen window has the
//! screen) nothing shows and nothing counts down: the banners wait, and the one that was shown starts again when it lifts.
//!
//! [`Banners`] is the widget, and [`follow`] listens to the bus. Nothing here has a timer: the one the Island sets is the
//! queue's deadline, and the signal match is a rule in the bus, not a poll.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gtk::prelude::*;

use autark_common::motion as shared;

use super::fader::Fader;
use super::motion::CONTENT_DELAY;
use super::pages::notifications::{self, Item};

/// How wide the notch is while it shows a banner.
pub const WIDTH: f64 = 460.0;
/// How long a banner stays after the pointer leaves it, so that one being read is not taken away at once.
pub const AFTER_HOVER: Duration = Duration::from_millis(1500);
/// How many banners wait their turn; the oldest waiting one is dropped beyond this.
pub const QUEUE: usize = 20;
/// The most action buttons a banner shows.
pub const BUTTONS: usize = 3;
/// A notification's urgency, as the `Banner` signal gives it.
pub const CRITICAL: u8 = 2;

/// One banner, as `notifyd` described it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: u32,
    pub app: String,
    /// An icon name or a file path (the notification's own picture when it came with one).
    pub icon: String,
    pub summary: String,
    pub body: String,
    /// Pairs of action key and label.
    pub actions: Vec<(String, String)>,
    pub urgency: u8,
    /// How long it stays; `None` until dismissed.
    pub timeout: Option<Duration>,
}

impl Notice {
    /// What the banner stays for: the time it asked for, but a critical one never expires.
    fn stays(&self) -> Option<Duration> {
        if self.urgency == CRITICAL {
            None
        } else {
            self.timeout
        }
    }

    /// The buttons: the actions that are not the `default` one (a click on the words runs that), at most [`BUTTONS`].
    pub fn buttons(&self) -> Vec<&(String, String)> {
        self.actions
            .iter()
            .filter(|(key, label)| key != "default" && !label.is_empty())
            .take(BUTTONS)
            .collect()
    }
}

/// What to draw: the banner and how many wait behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub banner: Notice,
    pub more: usize,
}

#[derive(Debug, Default)]
pub struct Queue {
    current: Option<(Notice, Option<Instant>)>,
    waiting: VecDeque<Notice>,
    hover: bool,
    blocked: bool,
}

impl Queue {
    pub fn view(&self) -> Option<View> {
        self.current.as_ref().map(|(banner, _)| View {
            banner: banner.clone(),
            more: self.waiting.len(),
        })
    }

    pub fn blocked(&self) -> bool {
        self.blocked
    }

    /// A banner arrives: it shows at once when nothing does, replaces one with its id, else waits.
    pub fn push(&mut self, banner: Notice, now: Instant) {
        if let Some((shown, until)) = &mut self.current
            && shown.id == banner.id
        {
            *until = banner.stays().map(|stay| now + stay);
            *shown = banner;
            return;
        }
        if let Some(waiting) = self.waiting.iter_mut().find(|b| b.id == banner.id) {
            *waiting = banner;
            return;
        }
        self.waiting.push_back(banner);
        while self.waiting.len() > QUEUE {
            self.waiting.pop_front();
        }
        if self.current.is_none() {
            self.advance(now);
        }
    }

    /// The notification of a banner is gone: its banner goes, shown or waiting.
    pub fn close(&mut self, id: u32, now: Instant) {
        self.waiting.retain(|b| b.id != id);
        if self.current.as_ref().is_some_and(|(b, _)| b.id == id) {
            self.advance(now);
        }
    }

    /// The listener put the banner shown away (Escape, a swipe); the next one comes.
    pub fn dismiss(&mut self, now: Instant) {
        if self.current.is_some() {
            self.advance(now);
        }
    }

    /// The pointer is on the banner, or has left it.
    pub fn set_hover(&mut self, on: bool, now: Instant) {
        self.hover = on;
        if !on && let Some((_, Some(until))) = &mut self.current {
            *until = (*until).max(now + AFTER_HOVER);
        }
    }

    /// Nothing shows while blocked, and the banner that was shown waits at the front and starts again after.
    pub fn set_blocked(&mut self, blocked: bool, now: Instant) {
        if self.blocked == blocked {
            return;
        }
        self.blocked = blocked;
        if blocked {
            if let Some((banner, _)) = self.current.take() {
                self.waiting.push_front(banner);
            }
        } else {
            self.advance(now);
        }
    }

    /// Time passed: a banner that has stayed its time goes, unless the pointer is on it.
    pub fn tick(&mut self, now: Instant) {
        if !self.hover
            && self
                .current
                .as_ref()
                .is_some_and(|(_, until)| until.is_some_and(|until| until <= now))
        {
            self.advance(now);
        }
    }

    /// When [`Queue::tick`] is next needed, if ever.
    pub fn deadline(&self) -> Option<Instant> {
        if self.hover {
            return None;
        }
        self.current.as_ref().and_then(|(_, until)| *until)
    }

    fn advance(&mut self, now: Instant) {
        self.current = if self.blocked {
            None
        } else {
            self.waiting.pop_front().map(|next| {
                let until = next.stays().map(|stay| now + stay);
                (next, until)
            })
        };
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The bus.

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Banners {
    fn open(&self, id: u32) -> zbus::Result<()>;
    fn invoke(&self, id: u32, action: &str) -> zbus::Result<()>;
    // Renamed by hand: the generated signal type is called `Banner` after the D-Bus name.
    #[zbus(signal, name = "Banner")]
    #[allow(clippy::too_many_arguments)]
    fn arrived(
        &self,
        id: u32,
        app: &str,
        icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<(String, String)>,
        urgency: u8,
        timeout_ms: u32,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    fn banner_closed(&self, id: u32) -> zbus::Result<()>;
}

/// What the bus says.
pub enum Event {
    Show(Notice),
    Closed(u32),
}

/// Sends what `notifyd` says about banners to `events`, until the connection ends. The match rules are the bus's; this
/// sleeps between signals.
pub async fn follow(events: async_channel::Sender<Event>) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let proxy = BannersProxy::new(&connection).await?;
    let shown = proxy
        .receive_arrived()
        .await?
        .filter_map(|signal| async move {
            let a = signal.args().ok()?;
            Some(Event::Show(Notice {
                id: a.id,
                app: a.app.to_owned(),
                icon: a.icon.to_owned(),
                summary: a.summary.to_owned(),
                body: a.body.to_owned(),
                actions: a.actions.clone(),
                urgency: a.urgency,
                timeout: (a.timeout_ms > 0).then(|| Duration::from_millis(u64::from(a.timeout_ms))),
            }))
        });
    let closed = proxy
        .receive_banner_closed()
        .await?
        .filter_map(|signal| async move { Some(Event::Closed(signal.args().ok()?.id)) });
    let mut events_in = futures_util::stream::select(shown.boxed_local(), closed.boxed_local());
    while let Some(event) = events_in.next().await {
        if events.send(event).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Tells `notifyd` without waiting that the words of a notification were clicked (`action` is `None`: open it) or that a
/// button was (`Some(key)`: run that action).
pub fn call(id: u32, action: Option<String>) {
    gtk::glib::spawn_future_local(async move {
        let result = async {
            let connection = zbus::Connection::session().await?;
            let proxy = BannersProxy::new(&connection).await?;
            match action {
                None => proxy.open(id).await,
                Some(key) => proxy.invoke(id, &key).await,
            }
        }
        .await;
        if let Err(err) = result {
            eprintln!("island: banner: {err}");
        }
    });
}

// ---------------------------------------------------------------------------------------------------------------------
// The widget.

/// What the banner's widget asks of the Island.
pub struct Handlers {
    /// The words were clicked: open the notification (and put the banner away).
    pub open: Box<dyn Fn(u32)>,
    /// A button: run this action of the notification.
    pub action: Box<ActionFn>,
    /// Escape, or a swipe.
    pub dismiss: Box<dyn Fn()>,
    /// The pointer is on the banner, or left it.
    pub hover: Box<dyn Fn(bool)>,
}

type ActionFn = dyn Fn(u32, &str);

/// The banner on the notch.
pub struct Banners {
    pub root: gtk::Box,
    /// What is drawn now, so the widgets are made again only when it changes.
    shown: std::cell::RefCell<Option<View>>,
    handlers: std::rc::Rc<Handlers>,
    /// Fades the content: out as a banner goes, in as one comes.
    fader: Fader,
    /// The banner has gone but its content stays, fading out, until the notch has shrunk (see [`Banners::finish`]).
    leaving: std::cell::Cell<bool>,
}

impl Banners {
    pub fn new(handlers: Handlers) -> Banners {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("island-banner");
        root.set_visible(false);
        let handlers = std::rc::Rc::new(handlers);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let handlers = handlers.clone();
            move |_, _, _| (handlers.hover)(true)
        });
        motion.connect_leave({
            let handlers = handlers.clone();
            move |_| (handlers.hover)(false)
        });
        root.add_controller(motion);
        // A flick away from the notch (up) or to either side puts the banner away.
        let swipe = gtk::GestureSwipe::new();
        swipe.connect_swipe({
            let handlers = handlers.clone();
            move |_, vx, vy| {
                if swiped_away(vx, vy) {
                    (handlers.dismiss)();
                }
            }
        });
        root.add_controller(swipe);
        let fader = Fader::new(&root);
        Banners {
            root,
            shown: std::cell::RefCell::default(),
            handlers,
            fader,
            leaving: std::cell::Cell::new(false),
        }
    }

    /// Whether a banner that has gone is still on the notch, fading, until [`finish`](Self::finish).
    pub fn leaving(&self) -> bool {
        self.leaving.get()
    }

    /// The notch has settled: what a banner that went left on it is taken away, so the notch holds no empty box.
    pub fn finish(&self) {
        if self.leaving.replace(false) && self.shown.borrow().is_none() {
            self.fader.set(1.0);
            self.root.set_visible(false);
            while let Some(child) = self.root.first_child() {
                self.root.remove(&child);
            }
        }
    }

    /// Draws `view` (or nothing). A banner that goes keeps its content and fades out over `FAST` while the notch shrinks
    /// round it; one that comes fades in a third of the way into the move.
    pub fn show(&self, view: Option<&View>) {
        if self.shown.borrow().as_ref() == view {
            return;
        }
        let there = self.root.is_visible();
        *self.shown.borrow_mut() = view.cloned();
        let Some(view) = view else {
            if there {
                self.leaving.set(true);
                self.fader.to(0.0, Duration::ZERO, shared::FAST);
            }
            return;
        };
        self.leaving.set(false);
        while let Some(child) = self.root.first_child() {
            self.root.remove(&child);
        }
        self.root.set_visible(true);
        if there {
            // One banner in place of another, or a banner back before the last one left: from the opacity it has.
            self.fader.to(1.0, Duration::ZERO, shared::FAST);
        } else {
            self.fader.set(0.0);
            self.fader.to(1.0, CONTENT_DELAY, shared::FAST);
        }
        let banner = &view.banner;
        let item = Item {
            id: banner.id,
            app: banner.app.clone(),
            icon: banner.icon.clone(),
            summary: banner.summary.clone(),
            body: banner.body.clone(),
            at: 0,
        };

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        top.add_css_class("island-banner-words");
        top.append(&notifications::icon(&item));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let app = gtk::Label::builder()
            .label(&banner.app)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        app.add_css_class("island-caption");
        head.append(&app);
        if view.more > 0 {
            let more = gtk::Label::new(Some(&format!("+{}", view.more)));
            more.add_css_class("island-chip");
            head.append(&more);
        }
        text.append(&head);
        let summary = gtk::Label::builder()
            .label(&banner.summary)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        summary.add_css_class("island-title");
        text.append(&summary);
        if !banner.body.is_empty() {
            let body = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(1)
                .build();
            match item.body_markup() {
                Some(markup) => body.set_markup(markup),
                None => body.set_text(&banner.body),
            }
            body.add_css_class("island-banner-body");
            text.append(&body);
        }
        top.append(&text);
        let click = gtk::GestureClick::new();
        let (handlers, id) = (self.handlers.clone(), banner.id);
        click.connect_released(move |_, _, _, _| (handlers.open)(id));
        top.add_controller(click);
        self.root.append(&top);

        let buttons = banner.buttons();
        if !buttons.is_empty() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.set_halign(gtk::Align::End);
            for (key, label) in buttons {
                let button = gtk::Button::with_label(label);
                button.add_css_class("island-step");
                let (handlers, id, key) = (self.handlers.clone(), banner.id, key.clone());
                button.connect_clicked(move |_| (handlers.action)(id, &key));
                row.append(&button);
            }
            self.root.append(&row);
        }
    }
}

/// Whether a swipe of this velocity (px/s) is a flick that puts the banner away: mostly sideways, or up toward the top edge,
/// and quick enough not to be a drag that was let go slowly.
pub fn swiped_away(vx: f64, vy: f64) -> bool {
    const FAST: f64 = 400.0;
    (vx.abs() >= FAST && vx.abs() > vy.abs()) || (vy <= -FAST && vy.abs() > vx.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn banner(id: u32, urgency: u8, timeout: Option<Duration>) -> Notice {
        Notice {
            id,
            app: "Clock".into(),
            icon: String::new(),
            summary: format!("Timer {id}"),
            body: "Done".into(),
            actions: Vec::new(),
            urgency,
            timeout,
        }
    }

    fn normal(id: u32) -> Notice {
        banner(id, 1, Some(secs(5)))
    }

    fn shown(q: &Queue) -> Option<u32> {
        q.view().map(|v| v.banner.id)
    }

    #[test]
    fn a_banner_shows_at_once_and_goes_when_its_time_is_up() {
        let (mut q, t) = (Queue::default(), Instant::now());
        assert_eq!(shown(&q), None);
        assert_eq!(q.deadline(), None);
        q.push(normal(1), t);
        assert_eq!(shown(&q), Some(1));
        assert_eq!(q.deadline(), Some(t + secs(5)));
        q.tick(t + secs(4));
        assert_eq!(shown(&q), Some(1));
        q.tick(t + secs(5));
        assert_eq!(shown(&q), None);
        assert_eq!(q.deadline(), None);
    }

    #[test]
    fn banners_that_arrive_together_wait_their_turn_and_the_one_shown_counts_them() {
        let (mut q, t) = (Queue::default(), Instant::now());
        for id in 1..=3 {
            q.push(normal(id), t);
        }
        let view = q.view().unwrap();
        assert_eq!((view.banner.id, view.more), (1, 2));
        q.tick(t + secs(5));
        let view = q.view().unwrap();
        assert_eq!((view.banner.id, view.more), (2, 1));
        // The next one's time starts when it shows, not when it came.
        assert_eq!(q.deadline(), Some(t + secs(10)));
        q.tick(t + secs(10));
        assert_eq!((shown(&q), q.view().unwrap().more), (Some(3), 0));
    }

    #[test]
    fn a_banner_with_the_id_of_one_there_replaces_it_where_it_is() {
        let (mut q, t) = (Queue::default(), Instant::now());
        q.push(normal(1), t);
        q.push(normal(2), t);
        let mut newer = normal(1);
        newer.summary = "Progress 50%".into();
        q.push(newer.clone(), t + secs(3));
        assert_eq!(q.view().unwrap().banner, newer);
        assert_eq!(q.view().unwrap().more, 1, "not queued twice");
        assert_eq!(q.deadline(), Some(t + secs(8)), "its time starts over");
        let mut later = normal(2);
        later.summary = "Second".into();
        q.push(later.clone(), t + secs(4));
        assert_eq!(q.view().unwrap().more, 1);
        q.dismiss(t + secs(4));
        assert_eq!(q.view().unwrap().banner, later);
    }

    #[test]
    fn a_critical_banner_and_one_that_asked_for_no_expiry_stay_until_they_are_dismissed() {
        let (mut q, t) = (Queue::default(), Instant::now());
        q.push(banner(1, CRITICAL, Some(secs(5))), t);
        assert_eq!(q.deadline(), None);
        q.tick(t + secs(3600));
        assert_eq!(shown(&q), Some(1));
        q.push(normal(2), t);
        q.dismiss(t + secs(10));
        assert_eq!(shown(&q), Some(2));
        let mut q = Queue::default();
        q.push(banner(3, 1, None), t);
        q.tick(t + secs(3600));
        assert_eq!(shown(&q), Some(3));
        q.dismiss(t);
        assert_eq!(shown(&q), None);
    }

    #[test]
    fn the_pointer_on_a_banner_holds_it_and_it_stays_a_moment_after_the_pointer_leaves() {
        let (mut q, t) = (Queue::default(), Instant::now());
        q.push(normal(1), t);
        q.set_hover(true, t + secs(1));
        assert_eq!(q.deadline(), None);
        q.tick(t + secs(60));
        assert_eq!(shown(&q), Some(1));
        q.set_hover(false, t + secs(60));
        assert_eq!(q.deadline(), Some(t + secs(60) + AFTER_HOVER));
        q.tick(t + secs(61));
        assert_eq!(shown(&q), Some(1));
        q.tick(t + secs(62));
        assert_eq!(shown(&q), None);
    }

    #[test]
    fn a_notification_that_is_gone_takes_its_banner_down_shown_or_waiting() {
        let (mut q, t) = (Queue::default(), Instant::now());
        for id in 1..=3 {
            q.push(normal(id), t);
        }
        q.close(2, t);
        assert_eq!(q.view().unwrap().more, 1);
        q.close(1, t + secs(1));
        assert_eq!(shown(&q), Some(3));
        q.close(9, t + secs(1));
        assert_eq!(shown(&q), Some(3));
        q.close(3, t + secs(2));
        assert_eq!(shown(&q), None);
    }

    #[test]
    fn while_blocked_nothing_shows_or_counts_down_and_the_banner_starts_again_after() {
        let (mut q, t) = (Queue::default(), Instant::now());
        q.push(normal(1), t);
        q.set_blocked(true, t + secs(2));
        assert_eq!(shown(&q), None);
        assert_eq!(q.deadline(), None);
        // Arriving while blocked, it waits behind the one that was on.
        q.push(normal(2), t + secs(3));
        assert_eq!(shown(&q), None);
        q.tick(t + secs(600));
        q.set_blocked(false, t + secs(600));
        let view = q.view().unwrap();
        assert_eq!((view.banner.id, view.more), (1, 1));
        assert_eq!(q.deadline(), Some(t + secs(605)));
    }

    #[test]
    fn only_the_newest_twenty_wait() {
        let (mut q, t) = (Queue::default(), Instant::now());
        for id in 0..40 {
            q.push(normal(id), t);
        }
        assert_eq!(shown(&q), Some(0));
        assert_eq!(q.view().unwrap().more, QUEUE);
        q.dismiss(t);
        assert_eq!(shown(&q), Some(20), "the oldest waiting ones were dropped");
    }

    #[test]
    fn the_default_action_is_the_click_and_the_rest_are_buttons_up_to_three() {
        let mut b = normal(1);
        b.actions = vec![
            ("default".into(), "Open".into()),
            ("reply".into(), "Reply".into()),
            ("mute".into(), "Mute".into()),
            ("a".into(), "A".into()),
            ("b".into(), "B".into()),
            ("blank".into(), String::new()),
        ];
        let keys: Vec<&str> = b.buttons().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["reply", "mute", "a"]);
    }

    #[test]
    fn a_quick_flick_sideways_or_up_puts_the_banner_away_and_a_slow_drag_or_a_flick_down_does_not()
    {
        assert!(swiped_away(900.0, 50.0));
        assert!(swiped_away(-900.0, 100.0));
        assert!(swiped_away(10.0, -900.0));
        assert!(!swiped_away(100.0, 50.0));
        assert!(!swiped_away(0.0, 900.0));
        assert!(!swiped_away(500.0, 600.0));
    }
}

//! The Manor's cards: what's coming up, chores, the fridge and its power, tonight's meal and groceries, from
//! `autark-manor`. Watched only while a card can be on screen. There is no money or approval here: the summary has no
//! field for either. Here is what the cards share, above all what they show when the Manor has nothing to show: the
//! first of them on the desktop says why, and the others rest. Each draws what it has in its own file.

mod chores;
mod coming_up;
mod fridge;
mod groceries;
mod meal;
mod power;

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autark_common::hours;
use autark_manor::client::ManorProxy;
use autark_manor::model::{Snapshot, State, Summary};
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;

use super::grid::Size;
use super::settings::Settings;
use super::{Sources, frame};
use crate::shared::Shared;
use chores::chores;
use coming_up::coming_up;
use fridge::fridge;
use groceries::groceries;
use meal::meal;
use power::{plug_age, power};

/// The most chores, watts and kWh a day a card is made for.
const MOST_CHORES: u64 = 999;
const MOST_WATTS: f64 = 9999.0;
const MOST_KWH: f64 = 999.9;

/// The last time taken for one: the year 2100, in Unix seconds.
const LATEST: i64 = 4_102_444_800;

/// A reading this many seconds old is no longer shown as current: the service reads every minute.
const CURRENT: i64 = 5 * 60;

/// The wait before asking a service that didn't answer again, doubling up to `LONGEST_RETRY`.
const RETRY: Duration = Duration::from_secs(30);

const LONGEST_RETRY: Duration = Duration::from_secs(15 * 60);

/// Whether trouble with the service has been said, so it isn't said again until it answers.
static SAID: AtomicBool = AtomicBool::new(false);

/// The last snapshot; none while the service hasn't been asked or doesn't answer.
pub type Feed = Shared<Option<Snapshot>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    ComingUp,
    Chores,
    Fridge,
    Power,
    Meal,
    Groceries,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::ComingUp,
        Kind::Chores,
        Kind::Fridge,
        Kind::Power,
        Kind::Meal,
        Kind::Groceries,
    ];

    /// What `widgets.toml` calls it.
    pub fn key(self) -> &'static str {
        match self {
            Kind::ComingUp => "manor-coming-up",
            Kind::Chores => "manor-chores",
            Kind::Fridge => "manor-fridge",
            Kind::Power => "manor-fridge-power",
            Kind::Meal => "manor-meal",
            Kind::Groceries => "manor-groceries",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::ComingUp => "Coming up",
            Kind::Chores => "Chores",
            Kind::Fridge => "Fridge",
            Kind::Power => "Fridge power",
            Kind::Meal => "Tonight’s meal",
            Kind::Groceries => "Groceries",
        }
    }

    /// The system colour of its tile.
    fn tint(self) -> &'static str {
        match self {
            Kind::ComingUp => "sys_red",
            Kind::Chores => "sys_purple",
            Kind::Fridge => "sys_cyan",
            Kind::Power => "sys_indigo",
            Kind::Meal => "sys_orange",
            Kind::Groceries => "sys_green",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Kind::ComingUp => "calendar-days",
            Kind::Chores => "list-checks",
            Kind::Fridge => "refrigerator",
            Kind::Power => "zap",
            Kind::Meal => "utensils",
            Kind::Groceries => "shopping-basket",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Kind::ComingUp => "coming",
            Kind::Chores => "chores",
            Kind::Fridge => "fridge",
            Kind::Power => "power",
            Kind::Meal => "meal",
            Kind::Groceries => "groceries",
        }
    }
}

/// Whether there is a manor to show at all.
pub fn has_account(snapshot: Option<&Snapshot>) -> bool {
    snapshot.is_some_and(|snapshot| snapshot.state != State::Unconfigured)
}

/// Watches the manor until dropped. While this runs, `autark-manor` reads the wall.
pub async fn follow(feed: Feed) {
    let mut wait = RETRY;
    loop {
        if let Err(err) = watch(&feed).await {
            // Said for the first time since it last answered: the waits start over too.
            if say(&err) {
                wait = RETRY;
            }
            feed.set(None);
        }
        glib::timeout_future(wait).await;
        wait = (wait * 2).min(LONGEST_RETRY);
    }
}

/// Asks once for what was last read, to learn whether there is an account while nothing is watched: the
/// switches in Edit widgets need to know. The wall is asked nothing.
pub async fn peek(feed: Feed) {
    let asked = async {
        let connection = zbus::Connection::session().await?;
        ManorProxy::new(&connection).await?.snapshot().await
    };
    match asked.await {
        Ok(snapshot) => set(&feed, &snapshot),
        Err(err) => {
            say(&err);
        }
    }
}

/// Logs `err` if nothing has been said since the service last answered, and says whether it did.
fn say(err: &zbus::Error) -> bool {
    let first = !SAID.swap(true, Ordering::Relaxed);
    if first {
        eprintln!("notifyd: the manor: {err}");
    }
    first
}

async fn watch(feed: &Feed) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let manor = ManorProxy::new(&connection).await?;
    let changes = manor.receive_changed().await?.map(Some);
    let restarts = manor.inner().receive_owner_changed().await?.map(|_| None);
    let _unwatch = Unwatch(manor.clone());
    manor.watch().await?;
    set(feed, &manor.snapshot().await?);
    let mut events = std::pin::pin!(futures_util::stream::select(changes, restarts));
    while let Some(event) = events.next().await {
        match event {
            Some(change) => set(feed, change.args()?.snapshot),
            // The service went or came back, and a new one knows of no watcher.
            None => {
                glib::timeout_future(Duration::from_secs(2)).await;
                manor.watch().await?;
                set(feed, &manor.snapshot().await?);
            }
        }
    }
    Err(zbus::Error::Failure("the connection ended".to_owned()))
}

fn set(feed: &Feed, snapshot: &str) {
    SAID.store(false, Ordering::Relaxed);
    let read = serde_json::from_str::<Value>(snapshot).and_then(|mut sent| {
        without_nuls(&mut sent);
        serde_json::from_value::<Snapshot>(sent)
    });
    match read {
        Ok(mut snapshot) => {
            cap(&mut snapshot);
            if feed.with(|held| held.as_ref() != Some(&snapshot)) {
                feed.set(Some(snapshot));
            }
        }
        Err(err) => eprintln!("notifyd: a manor snapshot didn't parse: {err}"),
    }
}

/// GTK cannot take a NUL: the label it goes to panics.
fn without_nuls(value: &mut Value) {
    match value {
        Value::String(text) => text.retain(|letter| letter != '\0'),
        Value::Array(items) => items.iter_mut().for_each(without_nuls),
        Value::Object(fields) => fields.values_mut().for_each(without_nuls),
        _ => {}
    }
}

/// Holds each number to what a card is made for: past it the figure is wrong, and too wide to draw.
fn cap(snapshot: &mut Snapshot) {
    let time = |at: &mut Option<i64>| *at = at.filter(|at| (0..=LATEST).contains(at));
    let watts = |watts: &mut Option<f64>| *watts = watts.map(|watts| watts.clamp(0.0, MOST_WATTS));
    time(&mut snapshot.as_of);
    let Some(summary) = &mut snapshot.summary else {
        return;
    };
    if let Some(chores) = &mut summary.chores {
        for count in [&mut chores.done, &mut chores.total] {
            *count = count.map(|count| count.min(MOST_CHORES));
        }
    }
    if let Some(fridge) = &mut summary.fridge {
        fridge.kwh_day = fridge.kwh_day.map(|kwh| kwh.clamp(0.0, MOST_KWH));
    }
    if let Some(power) = &mut summary.power {
        time(&mut power.at);
        time(&mut power.peak_at);
        watts(&mut power.watts);
        watts(&mut power.peak_w);
        for hour in power.hourly_w.iter_mut().flatten() {
            watts(hour);
        }
    }
}

/// Sends `Unwatch` when dropped. Leaving the bus would do too, but the connection may outlive this.
struct Unwatch(ManorProxy<'static>);

impl Drop for Unwatch {
    fn drop(&mut self) {
        let proxy = self.0.clone();
        glib::spawn_future_local(async move {
            let _ = proxy.unwatch().await;
        });
    }
}

/// What a card has to show, whichever card it is.
#[derive(Debug, PartialEq)]
enum Form<'a> {
    Hidden,
    Reading,
    /// Nothing old is shown, only why.
    Unread(String),
    Shown {
        summary: &'a Summary,
        /// Set when what is shown is old: `as of 14:05`.
        as_of: Option<String>,
    },
}

fn form<'a>(snapshot: Option<&'a Snapshot>, now: &glib::DateTime) -> Form<'a> {
    let Some(snapshot) = snapshot else {
        return Form::Hidden;
    };
    let read = snapshot.as_of.and_then(|at| read_at(at, now));
    let old = || read.as_ref().map(|at| format!("as of {at}"));
    let shown = |as_of| match &snapshot.summary {
        Some(summary) => Form::Shown { summary, as_of },
        None => Form::Reading,
    };
    match snapshot.state {
        State::Unconfigured => Form::Hidden,
        // Read before the service last started: old until the wall answers.
        State::Waiting | State::Stale => shown(old()),
        // Nobody watching leaves the last answer standing: it says its age until the next one comes.
        State::Ok => shown(old().filter(|_| {
            snapshot
                .as_of
                .is_some_and(|at| now.to_unix() - at > CURRENT)
        })),
        State::Offline => Form::Unread(match &read {
            Some(at) => format!("Offline since {at}"),
            None => "Offline".to_owned(),
        }),
        State::Refused => Form::Unread("Token refused".to_owned()),
        State::Locked => Form::Unread("Keyring locked".to_owned()),
        State::Bad => Form::Unread("Can’t read the manor".to_owned()),
    }
}

/// The time of day of `unix`, with the day when it isn't today's.
fn read_at(unix: i64, now: &glib::DateTime) -> Option<String> {
    let at = glib::DateTime::from_unix_utc(unix)
        .ok()?
        .to_timezone(&now.timezone())
        .ok()?;
    let time = clock((at.hour() * 60 + at.minute()) as u32, hours::twelve());
    Some(if at.ymd() == now.ymd() {
        time
    } else {
        format!("{} {time}", at.format("%-d %b").ok()?)
    })
}

/// `14:30` as minutes after midnight.
fn minutes(time: &str) -> Option<u32> {
    let (hour, minute) = time.split_once(':')?;
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn clock(minutes: u32, twelve: bool) -> String {
    hours::hm(minutes / 60 % 24, minutes % 60, twelve)
}

/// Whether `card` is the first Manor widget drawn on the desktop: the one that says why the Manor has nothing to
/// show. The cards are put on the grid in the layout's order, and one with no room is never put there.
fn leads(card: &gtk::Box) -> bool {
    card.ancestor(gtk::Fixed::static_type())
        .and_then(|grid| first_card(&grid))
        .is_some_and(|first| first == *card)
}

fn first_card(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.has_css_class("manor-card") {
        return Some(widget.clone());
    }
    std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
        .find_map(|child| first_card(&child))
}

/// The two places in a card that change. Not the card itself: what watches for it may not keep it alive.
struct Parts {
    /// At the header's right.
    corner: gtk::Box,
    /// Under the header.
    body: gtk::Box,
}

pub fn card(sources: &Sources, size: Size, kind: Kind) -> gtk::Box {
    built(&sources.manor, &sources.now, &sources.settings, size, kind)
}

fn built(
    feed: &Feed,
    now: &Shared<glib::DateTime>,
    settings: &Shared<Settings>,
    size: Size,
    kind: Kind,
) -> gtk::Box {
    let frame = frame::frame(size, kind.icon(), kind.tint(), kind.name());
    let corner = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    frame.accessory(&corner);
    let card = frame.card;
    card.add_css_class("manor-card");
    card.add_css_class(kind.class());
    let parts = Parts {
        corner,
        body: frame.body,
    };
    let draw = {
        let (feed, now, settings) = (feed.clone(), now.clone(), settings.clone());
        move |card: &gtk::Box| {
            let on = settings.with(|settings| settings.shows(kind.key()));
            feed.with(|snapshot| {
                now.with(|now| {
                    card.set_visible(on);
                    render(card, &parts, kind, size, snapshot.as_ref(), now);
                })
            });
        }
    };
    let draw = std::rc::Rc::new(draw);
    let again = draw.clone();
    feed.watch(&card, move |card, _| again(card));
    let again = draw.clone();
    now.watch(&card, move |card, _| again(card));
    let again = draw.clone();
    settings.watch(&card, move |card, _| again(card));
    // Which widget is first is known only once it has its place.
    card.connect_root_notify(move |card| {
        if card.root().is_some() {
            draw(card);
        }
    });
    card
}

fn render(
    card: &gtk::Box,
    parts: &Parts,
    kind: Kind,
    size: Size,
    snapshot: Option<&Snapshot>,
    now: &glib::DateTime,
) {
    let Parts { corner, body } = parts;
    for part in [corner, body] {
        while let Some(child) = part.first_child() {
            part.remove(&child);
        }
    }
    card.remove_css_class("resting");
    card.set_tooltip_text(None);
    match form(snapshot, now) {
        Form::Hidden => card.set_visible(false),
        Form::Reading => {
            card.add_css_class("resting");
            if leads(card) {
                body.append(&why(size, "house", "Reading…", false));
            } else {
                body.append(&blank(kind, size, 0.7));
            }
        }
        Form::Unread(said) => {
            card.add_css_class("resting");
            if leads(card) {
                let refused = snapshot.is_some_and(|snapshot| snapshot.state == State::Refused);
                body.append(&why(size, "cloud-off", &said, refused));
            } else {
                corner.append(&frame::sign("cloud-off", 16));
                body.append(&blank(kind, size, 0.7));
            }
            if let Some(problem) = snapshot.map(|snapshot| snapshot.problem.as_str())
                && !problem.is_empty()
            {
                card.set_tooltip_text(Some(problem));
            }
        }
        Form::Shown { summary, as_of } => {
            let as_of = match kind {
                Kind::Power => plug_age(summary, now).or(as_of),
                _ => as_of,
            };
            let content = match kind {
                Kind::ComingUp => coming_up(summary, now, size, as_of.is_some()),
                Kind::Chores => chores(summary, size, as_of.is_some()),
                Kind::Fridge => fridge(summary, size, as_of.is_some()),
                Kind::Power => power(summary, size, as_of.is_some()),
                Kind::Meal => meal(summary, size, as_of.is_some()),
                Kind::Groceries => groceries(summary, size, as_of.is_some()),
            };
            // A small card that says how old it is has no room for the picture as well.
            if content.empty && !(size == Size::Small && as_of.is_some()) {
                body.append(&blank(kind, size, 1.0));
            }
            for part in &content.body {
                body.append(part);
            }
            // A small card's header has no room beside its name.
            match (as_of, size) {
                (Some(as_of), Size::Small) => {
                    let pill = old(&as_of);
                    pill.set_vexpand(true);
                    pill.set_valign(gtk::Align::End);
                    pill.set_halign(gtk::Align::Start);
                    body.append(&pill);
                }
                (Some(as_of), _) => corner.append(&old(&as_of)),
                (None, _) => {
                    if let Some(pill) = &content.pill {
                        corner.append(pill);
                    }
                }
            }
        }
    }
}

/// Why the Manor has nothing to show, on the first of its widgets. A refused token is put right in Accounts.
fn why(size: Size, sign: &str, said: &str, refused: bool) -> gtk::Box {
    let small = size == Size::Small;
    let why = gtk::Box::new(
        if small {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        },
        if small { 6 } else { 12 },
    );
    why.set_vexpand(true);
    why.set_valign(gtk::Align::Center);
    let tile = icon(sign, 20);
    tile.add_css_class("widget-tile");
    tile.add_css_class("manor-why");
    tile.set_halign(gtk::Align::Start);
    tile.set_valign(gtk::Align::Center);
    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    words.set_valign(gtk::Align::Center);
    words.set_hexpand(true);
    words.append(&label("Manor", "manor-strong"));
    words.append(&cut(said, "manor-empty"));
    why.append(&tile);
    why.append(&words);
    if refused {
        let accounts = gtk::Button::with_label("Open Accounts");
        accounts.add_css_class("manor-button");
        accounts.set_halign(gtk::Align::Start);
        accounts.set_valign(gtk::Align::Center);
        accounts.connect_clicked(|_| {
            autark_common::launch::run_later("notifyd", &["autark-settings", "accounts"]);
        });
        why.append(&accounts);
    }
    why
}

/// A widget's own picture drawn with nothing in it, for one that rests or has nothing to show.
fn blank(kind: Kind, size: Size, opacity: f64) -> gtk::Widget {
    let picture: gtk::Widget = match kind {
        Kind::ComingUp => coming_up::blank().upcast(),
        Kind::Chores => chores::blank().upcast(),
        Kind::Fridge => fridge::blank().upcast(),
        Kind::Power => power::blank().upcast(),
        Kind::Meal => meal::plate(size.pixels().0 - 30, 66, 58, false).upcast(),
        Kind::Groceries => groceries::blank().upcast(),
    };
    picture.set_opacity(opacity);
    picture.set_vexpand(true);
    picture.set_valign(gtk::Align::Center);
    picture
}

/// What a card holds under its header.
struct Content {
    /// For the header's right.
    pill: Option<gtk::Widget>,
    body: Vec<gtk::Widget>,
    /// Nothing to show: the widget's blank picture, and the words under it.
    empty: bool,
}

impl Content {
    fn empty(line: &str) -> Self {
        Self {
            pill: None,
            // One line: a wrapped one is measured at its narrowest and makes the card too tall for its place.
            body: vec![cut(line, "manor-empty").upcast()],
            empty: true,
        }
    }

    /// The wall didn't send this part: nothing is made up for it.
    fn missing() -> Self {
        Self::empty("Not sent by the manor")
    }

    fn filled(body: Vec<gtk::Widget>) -> Self {
        Self {
            pill: None,
            body,
            empty: false,
        }
    }
}

/// Gives `widget` the name a screen reader speaks.
pub fn speak(widget: &impl IsA<gtk::Accessible>, name: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class(class);
    label
}

/// A label that takes the width it is given and cuts its text there; the whole of it is in its tooltip.
fn cut(text: &str, class: &str) -> gtk::Label {
    let label = label(text, class);
    label.set_tooltip_text(Some(text));
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label
}

/// An icon beside words that say the same, so a screen reader passes it by.
fn icon(name: &str, size: i32) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(format!("lucide-{name}-symbolic"))
        .pixel_size(size)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// `as of 14:05`, on a pill.
fn old(as_of: &str) -> gtk::Widget {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    pill.add_css_class("manor-pill");
    pill.append(&icon("history", 12));
    pill.append(&gtk::Label::new(Some(as_of)));
    pill.upcast()
}

fn pill_shape(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64) {
    let radius = (height / 2.0).min(width / 2.0);
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod fixtures {
    use autark_manor::model::Event;
    use gtk::glib;

    /// Tuesday 22 December 2026, at `hour:minute` UTC.
    pub fn now(hour: i32, minute: i32) -> glib::DateTime {
        glib::DateTime::from_utc(2026, 12, 22, hour, minute, 0.0).unwrap()
    }

    pub fn event(date: &str, time: Option<&str>, end: Option<&str>) -> Event {
        Event {
            date: date.to_owned(),
            time: time.map(str::to_owned),
            end: end.map(str::to_owned),
            title: "Event".to_owned(),
            allday: time.is_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use autark_manor::model::{Chores, Fridge, Item, Meal, Power};

    use super::fixtures::{event, now};
    use super::*;
    use crate::widgets::grid;

    /// An offline Manor's cards on a grid in a window, as the desktop puts them.
    struct Desk {
        feed: Feed,
        now: Shared<glib::DateTime>,
        settings: Shared<Settings>,
        grid: gtk::Fixed,
        _window: gtk::Window,
    }

    impl Desk {
        fn offline() -> Self {
            let grid = gtk::Fixed::new();
            let window = gtk::Window::new();
            window.set_child(Some(&grid));
            Self {
                feed: Shared::new(Some(Snapshot {
                    state: State::Offline,
                    as_of: None,
                    problem: String::new(),
                    summary: None,
                })),
                now: Shared::new(now(14, 30)),
                settings: Shared::new(Settings {
                    layout: grid::first_layout(),
                    ..Settings::default()
                }),
                grid,
                _window: window,
            }
        }

        fn put(&self, kind: Kind) -> (gtk::Box, gtk::Overlay) {
            let card = built(&self.feed, &self.now, &self.settings, Size::Small, kind);
            let slot = frame::slot(card.upcast_ref(), 168, 168);
            self.grid.put(&slot, 0.0, 0.0);
            (card, slot)
        }
    }

    fn says_why(widget: &gtk::Widget) -> bool {
        let here = widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Manor");
        here || std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
            .any(|child| says_why(&child))
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_first_manor_widget_drawn_says_why() {
        let desk = Desk::offline();
        // Coming up is first in the layout but had no room, so it is never put on the desktop.
        let chores = desk.put(Kind::Chores);
        let fridge = desk.put(Kind::Fridge);
        assert!(says_why(chores.0.upcast_ref()));
        assert!(!says_why(fridge.0.upcast_ref()));
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_card_taken_off_the_desktop_is_let_go() {
        let desk = Desk::offline();
        let (card, slot) = desk.put(Kind::Chores);
        let held = card.downgrade();
        desk.grid.remove(&slot);
        drop((card, slot));
        assert!(held.upgrade().is_none());
    }

    /// Loads the widgets' stylesheets, whose padding and fonts are part of a card's width.
    fn styled() {
        autark_common::theme::install(include_str!("../../notifyd.css"));
        autark_common::theme::install(crate::widgets::CSS);
    }

    /// Everything the wall can write, as 200 letters with nowhere to break them and numbers past any sense.
    fn wordy() -> Summary {
        let long = "W".repeat(200);
        let item = |done| Item {
            title: long.clone(),
            done,
            who: long.clone(),
            due: long.clone(),
            qty: long.clone(),
        };
        let titled = |date: &str, time: Option<&str>| {
            let mut made = event(date, time, None);
            made.title = long.clone();
            made
        };
        Summary {
            calendar: Some(vec![
                titled("2026-12-22", Some("16:00")),
                titled("2026-12-23", None),
                titled("2027-01-05", Some("10:00")),
            ]),
            chores: Some(Chores {
                list: Some((0..8).map(|at| item(at % 2 == 0)).collect()),
                done: Some(u64::MAX - 1),
                total: Some(u64::MAX),
            }),
            groceries: Some(vec![item(false); 9]),
            meal: Some(Meal {
                day: long.clone(),
                dinner: Some(long.clone()),
            }),
            fridge: Some(Fridge {
                running: Some(true),
                kwh_day: Some(1e300),
                ..Fridge::default()
            }),
            power: Some(Power {
                watts: Some(1e300),
                peak_w: Some(1e300),
                hourly_w: Some(vec![Some(40.0); 24]),
                ..Power::default()
            }),
            stale: false,
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn no_manor_card_asks_for_more_width_than_its_place() {
        styled();
        let at = now(14, 30);
        let mut wide = Vec::new();
        // Fresh, and old enough to say so.
        for (state, minutes) in [(State::Ok, 1), (State::Stale, 25)] {
            let feed: Feed = Shared::new(None);
            let sent = Snapshot {
                state,
                as_of: Some(at.to_unix() - minutes * 60),
                problem: String::new(),
                summary: Some(wordy()),
            };
            set(&feed, &serde_json::to_string(&sent).unwrap());
            for kind in Kind::ALL {
                for size in [Size::Small, Size::Medium, Size::Large] {
                    let now = Shared::new(at.clone());
                    let settings = Shared::new(Settings::default());
                    let card = built(&feed, &now, &settings, size, kind);
                    card.set_visible(true);
                    let least = card.measure(gtk::Orientation::Horizontal, -1).0;
                    if least > size.pixels().0 {
                        wide.push(format!("{kind:?} {size:?} {state:?}: {least}"));
                    }
                }
            }
        }
        assert!(wide.is_empty(), "{wide:#?}");
    }

    /// Every label in `widget`, however deep.
    fn labels(widget: &gtk::Widget) -> Vec<gtk::Label> {
        let here = widget.downcast_ref::<gtk::Label>().cloned();
        here.into_iter()
            .chain(
                std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
                    .flat_map(|child| labels(&child)),
            )
            .collect()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_text_that_can_be_cut_is_whole_in_its_tooltip() {
        let at = now(14, 30);
        let feed: Feed = Shared::new(Some(Snapshot {
            state: State::Ok,
            as_of: Some(at.to_unix()),
            problem: String::new(),
            summary: Some(wordy()),
        }));
        for kind in Kind::ALL {
            for size in [Size::Small, Size::Medium, Size::Large] {
                let now = Shared::new(at.clone());
                let settings = Shared::new(Settings::default());
                let card = built(&feed, &now, &settings, size, kind);
                for label in labels(card.upcast_ref()) {
                    // The header's is the widget's own name.
                    let cut = label.ellipsize() != gtk::pango::EllipsizeMode::None
                        && !label.has_css_class("widget-title");
                    if cut {
                        assert_eq!(
                            label.tooltip_text().as_deref(),
                            Some(label.text().as_str()),
                            "{kind:?} {size:?}"
                        );
                    }
                }
            }
        }
    }

    /// What the service sends, read back as the cards get it.
    fn taken(sent: &Snapshot) -> Snapshot {
        let feed: Feed = Shared::new(None);
        set(&feed, &serde_json::to_string(sent).unwrap());
        feed.get().unwrap()
    }

    #[test]
    fn a_nul_is_taken_out_of_the_text() {
        let held = taken(&Snapshot {
            state: State::Ok,
            as_of: None,
            problem: "a\0b".to_owned(),
            summary: Some(Summary {
                meal: Some(Meal {
                    day: "Mon\0day".to_owned(),
                    dinner: Some("\0Soup".to_owned()),
                }),
                groceries: Some(vec![Item {
                    title: "Ri\0ce".to_owned(),
                    qty: "5\0 kg".to_owned(),
                    ..Item::default()
                }]),
                ..Summary::default()
            }),
        });
        assert_eq!(held.problem, "ab");
        let summary = held.summary.unwrap();
        let meal = summary.meal.unwrap();
        assert_eq!(
            (meal.day.as_str(), meal.dinner.as_deref()),
            ("Monday", Some("Soup"))
        );
        let rice = &summary.groceries.unwrap()[0];
        assert_eq!((rice.title.as_str(), rice.qty.as_str()), ("Rice", "5 kg"));
    }

    #[test]
    fn a_number_past_any_sense_is_capped() {
        let held = taken(&Snapshot {
            state: State::Stale,
            as_of: Some(i64::MIN),
            problem: String::new(),
            summary: Some(Summary {
                chores: Some(Chores {
                    list: None,
                    done: Some(u64::MAX),
                    total: Some(u64::MAX),
                }),
                fridge: Some(Fridge {
                    kwh_day: Some(1e300),
                    ..Fridge::default()
                }),
                power: Some(Power {
                    watts: Some(1e300),
                    peak_w: Some(-5.0),
                    hourly_w: Some(vec![Some(1e300), None]),
                    at: Some(i64::MIN),
                    peak_at: Some(i64::MAX),
                }),
                ..Summary::default()
            }),
        });
        // A time that is no time is no time at all: nothing is counted from it.
        assert_eq!(held.as_of, None);
        let summary = held.summary.unwrap();
        let chores = summary.chores.unwrap();
        assert_eq!((chores.done, chores.total), (Some(999), Some(999)));
        assert_eq!(summary.fridge.unwrap().kwh_day, Some(999.9));
        let power = summary.power.unwrap();
        assert_eq!((power.watts, power.peak_w), (Some(9999.0), Some(0.0)));
        assert_eq!(power.hourly_w, Some(vec![Some(9999.0), None]));
        assert_eq!((power.at, power.peak_at), (None, None));
    }

    #[test]
    fn a_card_says_how_old_what_it_shows_is_and_shows_nothing_old_when_unread() {
        let at = now(14, 30);
        let mut snapshot = Snapshot {
            state: State::Ok,
            as_of: Some(at.to_unix() - 60),
            problem: String::new(),
            summary: Some(Summary::default()),
        };
        let as_of = |snapshot: &Snapshot| match form(Some(snapshot), &at) {
            Form::Shown { as_of, .. } => as_of,
            other => panic!("{other:?}"),
        };
        assert_eq!(as_of(&snapshot), None);
        snapshot.as_of = Some(at.to_unix() - 25 * 60);
        assert!(as_of(&snapshot).unwrap().contains(":05"));
        for state in [State::Stale, State::Waiting] {
            snapshot.state = state;
            let said = as_of(&snapshot).unwrap();
            assert!(said.starts_with("as of ") && said.contains(":05"), "{said}");
        }
        for (state, start) in [
            (State::Offline, "Offline since "),
            (State::Refused, "Token refused"),
            (State::Locked, "Keyring locked"),
            (State::Bad, "Can’t read"),
        ] {
            snapshot.state = state;
            match form(Some(&snapshot), &at) {
                Form::Unread(why) => assert!(why.starts_with(start), "{why}"),
                other => panic!("{other:?}"),
            }
        }
        // Yesterday's reading says so.
        snapshot.state = State::Stale;
        snapshot.as_of = Some(at.to_unix() - 24 * 60 * 60);
        assert!(as_of(&snapshot).unwrap().contains("21 Dec"));

        snapshot.state = State::Unconfigured;
        assert_eq!(form(Some(&snapshot), &at), Form::Hidden);
        assert_eq!(form(None, &at), Form::Hidden);
        assert!(!has_account(Some(&snapshot)) && !has_account(None));
        snapshot.state = State::Waiting;
        snapshot.summary = None;
        assert_eq!(form(Some(&snapshot), &at), Form::Reading);
        assert!(has_account(Some(&snapshot)));
    }
}

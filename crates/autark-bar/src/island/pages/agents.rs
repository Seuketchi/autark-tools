//! The AI Agents page: limits, what the period's tokens come to at list prices, work in progress, the trend, the top models
//! and projects, and a map of the last thirteen weeks. Every figure is worked out in [`super::super::usage`]; this file only
//! draws a [`View`].
//!
//! The page reads the agents service **only while it is open**: opening it starts [`agents::follow`] (which reads once and
//! then again when the service says something changed) and two timers, and closing it drops them and the data. The clock
//! of the work in progress ticks each second while an agent works; the countdowns are refreshed every 15 seconds.
//!
//! Colours are white at different strengths on the black notch; only a window that is filling up turns amber and then red.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

use crate::island::agents;
use crate::island::usage::{self, Data, Heat, Options, Period, Prices, Status, View};

/// The side of a day on the map and the gap between days, in px.
const DAY: i32 = 10;
const GAP: i32 = 2;
/// The clock ticks this often while an agent works, and the countdowns are refreshed this often otherwise.
const CLOCK: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(15);

const AMBER: (f64, f64, f64) = (1.0, 0.76, 0.28);
const RED: (f64, f64, f64) = (1.0, 0.36, 0.32);

/// The height the page last had, to tell when the card around it must be sized again. The card is sized from what the page
/// measures when it is switched to, and the page fills in later (the service answers a moment after it opens, and again
/// whenever its data changes), so the page says when its height is a different one.
#[derive(Debug, Default)]
struct Height(Cell<Option<i32>>);

impl Height {
    /// Whether `now` is not the height last seen (the first height is always news); it is remembered.
    fn moved(&self, now: i32) -> bool {
        self.0.replace(Some(now)) != Some(now)
    }

    /// Forgets the height: what the page measures next is news.
    fn forget(&self) {
        self.0.set(None);
    }
}

pub struct Page {
    pub widget: gtk::Box,
    periods: Vec<(Period, gtk::Button)>,
    mode: gtk::Button,
    note: gtk::Label,
    scroller: gtk::ScrolledWindow,
    /// Two or more providers: their limits cards share rows here, and the API value and Now go under them in `first`.
    limits: Columns,
    /// One provider: its limits card on the left and the API value and Now stacked on the right, so that the page has no
    /// hole beside a card that is half its width.
    solo: Columns,
    first: Columns,
    spend: gtk::Box,
    now: gtk::Box,
    trend: gtk::Box,
    models: gtk::Box,
    projects: gtk::Box,
    activity: gtk::Box,
    options: Cell<Options>,
    prices: Prices,
    data: RefCell<Data>,
    shown: RefCell<Option<View>>,
    active: Cell<bool>,
    follower: RefCell<Option<glib::JoinHandle<()>>>,
    timer: RefCell<Option<glib::SourceId>>,
    height: Height,
    /// Called when the page's height changed (see [`Height`]).
    on_resize: RefCell<Option<Box<dyn Fn()>>>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    for class in classes {
        label.add_css_class(class);
    }
    label
}

/// A card: a title and a body that is filled and refilled.
/// A caption that wraps onto a second line where it is long, instead of being cut.
fn wrapped(text: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    l.add_css_class("island-caption");
    l.add_css_class("island-small");
    l
}

fn card(title: &str) -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    outer.add_css_class("island-card");
    outer.set_hexpand(true);
    outer.set_valign(gtk::Align::Start);
    outer.append(&label(title, &["island-card-title"]));
    outer
}

/// Removes everything in a card after its title.
fn reset(card: &gtk::Box) {
    while let Some(last) = card.last_child() {
        if Some(&last) == card.first_child().as_ref() {
            break;
        }
        card.remove(&last);
    }
}

/// Two columns of the same width, each a stack of cards, so that a short card does not leave a hole beside a tall one.
#[derive(Clone)]
struct Columns {
    widget: gtk::Box,
    left: gtk::Box,
    right: gtk::Box,
}

impl Columns {
    fn new() -> Columns {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        widget.set_homogeneous(true);
        let column = || {
            let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
            column.set_valign(gtk::Align::Start);
            column
        };
        let (left, right) = (column(), column());
        widget.append(&left);
        widget.append(&right);
        Columns {
            widget,
            left,
            right,
        }
    }

    /// Adds a card to the shorter of the columns, the left one first.
    fn add(&self, card: &gtk::Box) {
        let height = |c: &gtk::Box| c.measure(gtk::Orientation::Vertical, -1).1;
        if height(&self.left) <= height(&self.right) {
            self.left.append(card);
        } else {
            self.right.append(card);
        }
    }

    fn clear(&self) {
        for column in [&self.left, &self.right] {
            while let Some(child) = column.first_child() {
                column.remove(&child);
            }
        }
    }
}

fn rgb(cr: &gtk::cairo::Context, color: (f64, f64, f64), alpha: f64) {
    cr.set_source_rgba(color.0, color.1, color.2, alpha);
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    let r = (h / 2.0).min(w / 2.0).min(2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

/// The bar of a window: the trough, what is used, and a tick for how far through the window time is.
fn meter_bar(m: &usage::Meter) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_height(8);
    area.set_hexpand(true);
    area.set_tooltip_text(Some(&m.tip));
    let (fill, pace, heat) = (m.fill, m.pace, m.heat);
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (f64::from(w), f64::from(h));
        let y = (h - 4.0) / 2.0;
        rgb(cr, (1.0, 1.0, 1.0), 0.18);
        rounded(cr, 0.0, y, w, 4.0);
        let _ = cr.fill();
        if let Some(fill) = fill {
            match heat {
                Heat::Cool => rgb(cr, (1.0, 1.0, 1.0), 1.0),
                Heat::Warm => rgb(cr, AMBER, 1.0),
                Heat::Hot => rgb(cr, RED, 1.0),
            }
            rounded(cr, 0.0, y, (w * fill).max(4.0).min(w), 4.0);
            let _ = cr.fill();
        }
        if let Some(pace) = pace {
            let x = (w * pace).clamp(1.0, w - 1.0);
            rgb(cr, (1.0, 1.0, 1.0), 0.9);
            cr.set_line_width(2.0);
            cr.move_to(x, 0.0);
            cr.line_to(x, h);
            let _ = cr.stroke();
        }
    });
    area
}

fn meter(m: &usage::Meter) -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 2);
    if m.stale.is_some() {
        outer.add_css_class("stale");
    }
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = label(&m.label, &["island-caption"]);
    name.set_hexpand(true);
    let value = label(&m.value, &["island-figure"]);
    value.set_xalign(1.0);
    top.append(&name);
    top.append(&value);
    outer.append(&top);
    outer.append(&meter_bar(m));
    let mut under = Vec::new();
    if !m.countdown.is_empty() {
        under.push(format!("renews in {}", m.countdown));
    }
    if let Some(age) = &m.stale {
        under.push(format!("read {age}"));
    }
    if !under.is_empty() {
        outer.append(&label(
            &under.join(" · "),
            &["island-caption", "island-small"],
        ));
    }
    outer
}

fn limits_card(c: &usage::LimitsCard) -> gtk::Box {
    let card = card(&c.title);
    // The title row also holds the plan chip and, while the agent works, a dot.
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(title) = card.first_child() {
        card.remove(&title);
        title.set_hexpand(true);
        head.append(&title);
    }
    if !c.plan.is_empty() {
        head.append(&label(&c.plan, &["island-chip"]));
    }
    if c.working {
        let dot = label("●", &["island-working"]);
        dot.set_tooltip_text(Some("Working now"));
        head.append(&dot);
    }
    card.prepend(&head);
    for m in &c.meters {
        card.append(&meter(m));
    }
    card
}

fn fill_spend(card: &gtk::Box, s: &usage::Spend) {
    reset(card);
    card.append(&label(&s.value, &["island-big"]));
    let split = s.split.clone();
    if !split.is_empty() {
        let bar = gtk::DrawingArea::new();
        bar.set_content_height(6);
        bar.set_hexpand(true);
        let shares: Vec<f64> = split.iter().map(|(_, f, _)| *f).collect();
        bar.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (f64::from(w), f64::from(h));
            let mut x = 0.0;
            for (i, f) in shares.iter().enumerate() {
                let seg = (w * f).max(2.0).min(w - x);
                rgb(cr, (1.0, 1.0, 1.0), [1.0, 0.6, 0.35, 0.2][i.min(3)]);
                cr.rectangle(x, 0.0, (seg - 1.0).max(1.0), h);
                let _ = cr.fill();
                x += seg;
            }
        });
        let legend: Vec<String> = split
            .iter()
            .map(|(name, f, value)| {
                format!("{name} {}%", (f * 100.0).round() as u64) + &format!(" · {value}")
            })
            .collect();
        bar.set_tooltip_text(Some(&legend.join("\n")));
        card.append(&bar);
        card.append(&wrapped(
            &split
                .iter()
                .map(|(n, f, _)| format!("{n} {}%", (f * 100.0).round() as u64))
                .collect::<Vec<_>>()
                .join(" · "),
        ));
    }
    let foot = label(
        &format!("{} · {}", s.tokens, s.cache),
        &["island-caption", "island-small"],
    );
    if !s.saved.is_empty() {
        foot.set_tooltip_text(Some(&s.saved));
    }
    card.append(&foot);
    for text in &s.multiples {
        card.append(&label(text, &["island-chip"]));
    }
}

fn fill_now(card: &gtk::Box, n: &usage::Now) {
    reset(card);
    if n.rows.is_empty() {
        card.append(&label("—", &["island-figure"]));
        card.append(&label(
            "Nothing has run yet.",
            &["island-caption", "island-small"],
        ));
        return;
    }
    for row in &n.rows {
        let title = label(&row.title, &["island-figure"]);
        if row.working {
            title.add_css_class("island-working");
        }
        card.append(&title);
        card.append(&wrapped(&row.detail));
    }
    if n.more > 0 {
        card.append(&label(
            &format!("+{} more", n.more),
            &["island-caption", "island-small"],
        ));
    }
}

fn fill_trend(card: &gtk::Box, v: &View, period: Period) {
    reset(card);
    card.append(&label(
        &format!("{} · {}", v.measure, period.label()),
        &["island-caption", "island-small"],
    ));
    let amounts: Vec<f64> = v.trend.iter().map(|b| b.amount).collect();
    let tips: Vec<String> = v.trend.iter().map(|b| b.tip.clone()).collect();
    let n = amounts.len().max(1);
    let area = gtk::DrawingArea::new();
    area.set_content_height(56);
    area.set_hexpand(true);
    let drawn = amounts.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (f64::from(w), f64::from(h));
        let max = drawn.iter().copied().fold(0.0, f64::max);
        let gap = 2.0;
        let bar = ((w - gap * (drawn.len() as f64 - 1.0)) / drawn.len().max(1) as f64).max(1.0);
        for (i, x) in drawn.iter().enumerate() {
            let height = if max > 0.0 && *x > 0.0 {
                (h * x / max).max(2.0)
            } else {
                1.0
            };
            rgb(cr, (1.0, 1.0, 1.0), if *x > 0.0 { 0.9 } else { 0.18 });
            cr.rectangle(i as f64 * (bar + gap), h - height, bar, height);
            let _ = cr.fill();
        }
    });
    area.set_has_tooltip(true);
    area.connect_query_tooltip(move |area, x, _, _, tip| {
        let w = area.width().max(1);
        let i = ((x.max(0) * n as i32) / w).clamp(0, n as i32 - 1) as usize;
        tips.get(i).is_some_and(|text| {
            tip.set_text(Some(text));
            true
        })
    });
    card.append(&area);
    let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let [start, middle, end] = &v.trend_axis;
    let (a, b, c) = (
        label(start, &["island-caption", "island-small"]),
        label(middle, &["island-caption", "island-small"]),
        label(end, &["island-caption", "island-small"]),
    );
    a.set_hexpand(true);
    b.set_hexpand(true);
    b.set_xalign(0.5);
    c.set_hexpand(true);
    c.set_xalign(1.0);
    for l in [&a, &b, &c] {
        axis.append(l);
    }
    card.append(&axis);
}

fn fill_shares(card: &gtk::Box, shares: &[usage::Share]) {
    reset(card);
    if shares.is_empty() {
        card.append(&label("—", &["island-figure"]));
        return;
    }
    for s in shares {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = label(&s.name, &["island-caption"]);
        name.set_hexpand(true);
        let figure = label(
            &format!("{} · {}", s.figure, s.percent),
            &["island-caption"],
        );
        figure.set_xalign(1.0);
        row.append(&name);
        row.append(&figure);
        card.append(&row);
        let bar = gtk::ProgressBar::new();
        crate::island::speak::name(&bar, &format!("{} share", s.name));
        bar.set_fraction(s.fraction.clamp(0.0, 1.0));
        card.append(&bar);
    }
}

/// What the button that turns the limits round says.
fn mode_name(left: bool) -> &'static str {
    if left {
        "Limits shown as the share left"
    } else {
        "Limits shown as the share used"
    }
}

fn fill_activity(card: &gtk::Box, a: &usage::Activity) {
    reset(card);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let weeks = a.weeks.clone();
    let columns = weeks.len() as i32;
    let map = gtk::DrawingArea::new();
    map.set_content_width(columns * (DAY + GAP) - GAP);
    map.set_content_height(7 * (DAY + GAP) - GAP);
    map.set_valign(gtk::Align::Start);
    let drawn = weeks.clone();
    map.set_draw_func(move |_, cr, _, _| {
        for (c, week) in drawn.iter().enumerate() {
            for (r, day) in week.iter().enumerate() {
                let Some(day) = day else { continue };
                let alpha = [0.1, 0.3, 0.5, 0.75, 1.0][usize::from(day.level.min(4))];
                rgb(cr, (1.0, 1.0, 1.0), alpha);
                rounded(
                    cr,
                    f64::from(c as i32 * (DAY + GAP)),
                    f64::from(r as i32 * (DAY + GAP)),
                    f64::from(DAY),
                    f64::from(DAY),
                );
                let _ = cr.fill();
            }
        }
    });
    map.set_has_tooltip(true);
    map.connect_query_tooltip(move |_, x, y, _, tip| {
        let (c, r) = (x / (DAY + GAP), y / (DAY + GAP));
        let cell = usize::try_from(c)
            .ok()
            .and_then(|c| weeks.get(c))
            .and_then(|week| usize::try_from(r).ok().and_then(|r| week.get(r)))
            .and_then(|d| d.as_ref());
        cell.is_some_and(|d| {
            tip.set_text(Some(&d.tip));
            true
        })
    });
    row.append(&map);
    let stats = gtk::Box::new(gtk::Orientation::Vertical, 2);
    stats.set_valign(gtk::Align::Center);
    stats.append(&label(
        &format!("{} day streak", a.streak),
        &["island-figure"],
    ));
    stats.append(&label(
        &format!("{} active days", a.active),
        &["island-caption", "island-small"],
    ));
    stats.append(&label(
        &format!("Busiest {}", a.busiest),
        &["island-caption", "island-small"],
    ));
    row.append(&stats);
    card.append(&row);
}

impl Page {
    pub fn new(height: i32) -> Rc<Page> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-agents");

        // The period menu and the way limits read, in the top row.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mut periods = Vec::new();
        for period in Period::ALL {
            let button = gtk::Button::with_label(period.label());
            button.add_css_class("island-choice");
            top.append(&button);
            periods.push((period, button));
        }
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        top.append(&spacer);
        let mode = gtk::Button::with_label("Left");
        mode.add_css_class("island-choice");
        mode.set_tooltip_text(Some("Show limits as the share left or the share used"));
        crate::island::speak::name(&mode, mode_name(true));
        top.append(&mode);
        widget.append(&top);

        let note = label("", &["island-caption"]);
        note.set_visible(false);
        widget.append(&note);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let limits = Columns::new();
        limits.widget.set_visible(false);
        let solo = Columns::new();
        solo.widget.set_visible(false);
        let (spend, now) = (card("API value"), card("Now"));
        let first = Columns::new();
        first.left.append(&spend);
        first.right.append(&now);
        let trend = card("Trend");
        let (models, projects) = (card("Models"), card("Projects"));
        let second = Columns::new();
        second.left.append(&models);
        second.right.append(&projects);
        let activity = card("Activity");
        for part in [
            limits.widget.upcast_ref::<gtk::Widget>(),
            solo.widget.upcast_ref(),
            first.widget.upcast_ref(),
            trend.upcast_ref(),
            second.widget.upcast_ref(),
            activity.upcast_ref(),
        ] {
            content.append(part);
        }
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(height);
        scroller.set_child(Some(&content));
        scroller.add_css_class("island-scroll");
        scroller.set_visible(false);
        widget.append(&scroller);
        widget.set_visible(false);

        let page = Rc::new(Page {
            widget,
            periods,
            mode,
            note,
            scroller,
            limits,
            solo,
            first,
            spend,
            now,
            trend,
            models,
            projects,
            activity,
            options: Cell::new(Options {
                period: Period::Today,
                left: true,
            }),
            prices: Prices::load(),
            data: RefCell::default(),
            shown: RefCell::new(None),
            active: Cell::new(false),
            follower: RefCell::new(None),
            timer: RefCell::new(None),
            height: Height::default(),
            on_resize: RefCell::new(None),
        });
        for (period, button) in &page.periods {
            let (weak, period) = (Rc::downgrade(&page), *period);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    let mut options = page.options.get();
                    options.period = period;
                    page.options.set(options);
                    page.refresh();
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.mode.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                let mut options = page.options.get();
                options.left = !options.left;
                page.options.set(options);
                page.refresh();
            }
        });
        page
    }

    /// The most the page grows before it scrolls, in px; the card is sized again when this changes how tall the page is.
    pub fn set_height(&self, height: i32) {
        self.scroller.set_max_content_height(height);
    }

    /// What to do when the page's height changes: the card that holds it is sized again.
    pub fn set_on_resize(&self, f: impl Fn() + 'static) {
        *self.on_resize.borrow_mut() = Some(Box::new(f));
    }

    /// The page is the one shown (or not). Opening reads the service and starts the timers; closing stops them and lets go
    /// of the data.
    pub fn set_active(self: &Rc<Self>, on: bool) {
        if self.active.replace(on) == on {
            return;
        }
        if !on {
            if let Some(follower) = self.follower.borrow_mut().take() {
                follower.abort();
            }
            if let Some(timer) = self.timer.borrow_mut().take() {
                timer.remove();
            }
            *self.data.borrow_mut() = Data::default();
            *self.shown.borrow_mut() = None;
            self.height.forget();
            return;
        }
        self.refresh();
        let weak = Rc::downgrade(self);
        *self.follower.borrow_mut() = Some(glib::spawn_future_local(async move {
            let result = agents::follow(|data| {
                if let Some(page) = weak.upgrade() {
                    *page.data.borrow_mut() = data;
                    page.refresh();
                }
            })
            .await;
            if let Err(err) = result {
                eprintln!("island: agents page: {err}");
            }
        }));
        self.schedule();
    }

    /// The next tick: each second while an agent works (its clock), every 15 seconds otherwise (the countdowns).
    fn schedule(self: &Rc<Self>) {
        let working = self.data.borrow().sessions.iter().any(|s| s.2 == "working");
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(if working { CLOCK } else { SLOW }, move || {
            let Some(page) = weak.upgrade() else { return };
            // This source is spent; forget it so that closing the page does not remove it twice.
            page.timer.borrow_mut().take();
            if page.active.get() {
                page.refresh();
                page.schedule();
            }
        });
        *self.timer.borrow_mut() = Some(id);
    }

    /// Places the limits cards and the cards that go with them. With one card it fills the left half and the API value and
    /// Now are stacked in the right; with more, the limits cards share rows and the API value and Now go under them.
    fn arrange(&self, cards: &[gtk::Box]) {
        for column in [&self.solo.left, &self.solo.right] {
            while let Some(child) = column.first_child() {
                column.remove(&child);
            }
        }
        self.limits.clear();
        for column in [&self.first.left, &self.first.right] {
            while let Some(child) = column.first_child() {
                column.remove(&child);
            }
        }
        let single = cards.len() == 1;
        if let [only] = cards {
            // The one card is as tall as the two beside it.
            only.set_valign(gtk::Align::Fill);
            only.set_vexpand(true);
            self.solo.left.set_valign(gtk::Align::Fill);
            self.solo.left.append(only);
            self.solo.right.append(&self.spend);
            self.solo.right.append(&self.now);
        } else {
            for c in cards {
                self.limits.add(c);
            }
            self.first.left.append(&self.spend);
            self.first.right.append(&self.now);
        }
        self.solo.widget.set_visible(single);
        self.limits.widget.set_visible(cards.len() > 1);
        self.first.widget.set_visible(!single);
    }

    /// Works out the view for now and redraws the cards that changed.
    fn refresh(&self) {
        let options = self.options.get();
        let view = usage::compute(&self.data.borrow(), options, &self.prices, now_ms());
        for (period, button) in &self.periods {
            set_class(button, "on", *period == options.period);
        }
        self.mode
            .set_label(if options.left { "Left" } else { "Used" });
        crate::island::speak::name(&self.mode, mode_name(options.left));
        let mut shown = self.shown.borrow_mut();
        let old = shown.as_ref();
        let changed = |f: &dyn Fn(&View) -> bool| old.is_none_or(f);

        let note = match (view.status, view.partial) {
            (Status::Reading, _) => "Reading the logs…",
            (Status::Empty, _) => "No agent has left logs on this machine.",
            (Status::Ready, true) => "Still reading older logs; the totals will grow.",
            (Status::Ready, false) => "",
        };
        self.note.set_label(note);
        self.note.set_visible(!note.is_empty());
        self.scroller.set_visible(view.status == Status::Ready);

        if changed(&|o| o.limits != view.limits) {
            let cards: Vec<gtk::Box> = view.limits.iter().map(limits_card).collect();
            self.arrange(&cards);
        }
        if changed(&|o| o.spend != view.spend) {
            fill_spend(&self.spend, &view.spend);
        }
        if changed(&|o| o.now != view.now) {
            fill_now(&self.now, &view.now);
        }
        if changed(&|o| {
            o.trend != view.trend || o.trend_axis != view.trend_axis || o.measure != view.measure
        }) {
            fill_trend(&self.trend, &view, options.period);
        }
        if changed(&|o| o.models != view.models) {
            fill_shares(&self.models, &view.models);
        }
        if changed(&|o| o.projects != view.projects) {
            fill_shares(&self.projects, &view.projects);
        }
        if changed(&|o| o.activity != view.activity) {
            fill_activity(&self.activity, &view.activity);
        }
        *shown = Some(view);
        drop(shown);
        // The width the page has inside the card; its height follows from what it now holds.
        let height = self.widget.measure(gtk::Orientation::Vertical, 340).1;
        if self.height.moved(height)
            && let Some(resize) = self.on_resize.borrow().as_ref()
        {
            resize();
        }
    }
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// The page and a card of shares, for the screen-reader name test.
#[cfg(test)]
pub(crate) fn sample() -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&Page::new(400).widget);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fill_shares(
        &card,
        &[usage::Share {
            name: "Opus".into(),
            figure: "2M".into(),
            percent: "60%".into(),
            fraction: 0.6,
        }],
    );
    root.append(&card);
    root.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_told_when_the_page_changes_height_and_not_when_it_does_not() {
        let height = Height::default();
        // The first height is news, a repeat is not, a different one is again; and a page that closed starts over.
        assert!(height.moved(52));
        assert!(!height.moved(52));
        assert!(height.moved(336));
        assert!(!height.moved(336));
        assert!(height.moved(52));
        height.forget();
        assert!(height.moved(52));
    }
}

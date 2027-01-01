//! The sheet: the person picked on the left. Their card on top, in the light where they are; under it the ways to
//! reach them and what else is known. A card is deleted only after the question, and stays until the server says so.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::time::Duration;

use autark_common::theme;
use autark_common::{kit, launch, motion};
use autark_pim::vcard::{Birthday, Contact, label};
use chrono::{NaiveDate, Timelike, Utc};
use gtk::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use super::theirtime::{self, TheirTime};
use super::{Contacts, clear, empty_state, everyone, face, groups, is_frost, list, search, states};
use crate::backend::{self, Book, Stored};
use crate::{editor, logic};

/// How high the card is, with their time on an arc and with it on a line of its own.
const TALL: i32 = 220;
const TALL_WITH_LINE: i32 = 236;
/// The narrowest card that has room for the arc beside the name.
const ARC_NEEDS: i32 = 540;
/// Their face, and the room round it in a wide card and a narrow one.
const FACE: i32 = 88;
const ROOM: (i32, i32) = (24, 16);
/// How long the clock takes from the last hour to theirs.
const CLOCK_RUNS: f64 = 600_000.0;
/// How long a row says it was copied.
const COPIED_FOR: Duration = Duration::from_secs(3);

const MAIL: &str = "M5 5.5L19 5.5A2 2 0 0 1 21 7.5L21 16.5A2 2 0 0 1 19 18.5L5 18.5A2 2 0 0 1 3 16.5L3 7.5A2 2 0 0 1 5 5.5ZM4 7L12 13L20 7";
const CALL: &str = "M6 3.5L9 3.5L10.5 8L8.3 9.6A12 12 0 0 0 14.4 15.7L16 13.5L20.5 15L20.5 18A2.5 2.5 0 0 1 18 20.5A14.5 14.5 0 0 1 3.5 6A2.5 2.5 0 0 1 6 3.5Z";
const PIN: &str =
    "M12 21L6.3 13.1A7 7 0 1 1 17.7 13.1ZM9.6 9A2.4 2.4 0 1 1 14.4 9A2.4 2.4 0 1 1 9.6 9Z";
const CAKE: &str = "M5.5 12L18.5 12A1.5 1.5 0 0 1 20 13.5L20 18.5A1.5 1.5 0 0 1 18.5 20L5.5 20A1.5 1.5 0 0 1 4 18.5L4 13.5A1.5 1.5 0 0 1 5.5 12ZM4 16L20 16M12 12L12 8.5M12 5L12.01 5";
const NOTE: &str = "M6.5 3.5L17.5 3.5A1.5 1.5 0 0 1 19 5L19 19A1.5 1.5 0 0 1 17.5 20.5L6.5 20.5A1.5 1.5 0 0 1 5 19L5 5A1.5 1.5 0 0 1 6.5 3.5ZM8.5 8L15.5 8M8.5 12L15.5 12M8.5 16L12.5 16";
const SUN: &str = "M8 12A4 4 0 1 1 16 12A4 4 0 1 1 8 12ZM12 3L12 5M12 19L12 21M3 12L5 12M19 12L21 12M5.6 5.6L7 7M17 17L18.4 18.4M5.6 18.4L7 17M17 7L18.4 5.6";
const MOON: &str = "M20 14.5A8.5 8.5 0 1 1 9.5 4A7 7 0 0 0 20 14.5Z";
const WARN: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14M12 16.8L12.01 16.8";
const DOTS: &str = "M5 12L5.01 12M12 12L12.01 12M19 12L19.01 12";

/// What the card remembers from one drawing to the next.
#[derive(Default)]
pub(super) struct State {
    /// The delete that didn't happen, said over the card it was of.
    failed: RefCell<Option<Failed>>,
    /// The cards being deleted now, by their address on the server.
    deleting: RefCell<HashSet<String>>,
    /// Whose card was drawn last, and the minute of the day it showed.
    last: RefCell<Option<(String, Option<u32>)>>,
}

struct Failed {
    url: String,
    /// The version that was asked about.
    etag: String,
    title: String,
    why: String,
}

pub(super) fn draw(me: &Rc<Contacts>, stored: Option<&Stored>) {
    // A form that is open has the sheet: nothing is drawn over what is being typed.
    if me.editor.is_open() {
        return;
    }
    clear(&me.detail);
    // A page with something to say takes the sheet before any card.
    if states::draw(me) || search::draw(me) || groups::draw(me) {
        return;
    }
    let Some(stored) = stored else {
        me.card.last.take();
        if everyone::draw(me) {
            return;
        }
        if is_frost(&theme::look()) {
            let empty = empty_state("avatar-default-symbolic", "Select a contact.");
            empty.set_vexpand(true);
            empty.set_valign(gtk::Align::Center);
            me.detail.append(&empty);
            return;
        }
        let empty = gtk::Label::builder()
            .label("Select a contact.")
            .xalign(0.0)
            .build();
        empty.add_css_class("empty");
        me.detail.append(&empty);
        return;
    };
    let another = |failed: &Failed| failed.url != stored.url;
    if me.card.failed.borrow().as_ref().is_some_and(another) {
        me.card.failed.take();
    }
    if let Some(notice) = notice(me, stored) {
        me.detail.append(&notice);
    }
    me.detail.append(&hero(me, stored));
    reach(me, &stored.contact);
    about(me, &stored.contact);
}

/// A word a screen reader reads out as it appears. `announce` crashes where there is no accessibility bus.
fn alert(word: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(word)
        .accessible_role(gtk::AccessibleRole::Alert)
        .build()
}

/// A drawing of `glyph`, `size` high, in whatever colour `colour` says at each draw.
fn drawn(
    glyph: &'static str,
    size: i32,
    colour: impl Fn() -> String + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_draw_func(move |_, cr, _, _| {
        kit::source(cr, &colour());
        kit::stroke(cr, glyph, f64::from(size));
    });
    theme::redraw_on_change(&area);
    area
}

/// Words on the card: one line, cut short where there is no room.
fn ink(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(["ink", class])
        .build();
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label
}

/// The hour the card shows, which its sky, its arc and its words are drawn by. It runs while the card turns to it.
struct Light {
    /// The minute of their day.
    minute: Cell<u32>,
    /// How much of the sky is night's, from 0 to 1.
    night: Cell<f64>,
    /// The room round the face, for the ring behind it.
    room: Cell<i32>,
}

impl Light {
    fn dark(&self) -> bool {
        self.night.get() >= 0.5
    }
}

/// Where the sun or the moon is at `minute`: whether it is the moon, and how far it is over its arc.
fn on_arc(minute: u32) -> (bool, f64) {
    let night = !(6 * 60..18 * 60).contains(&minute);
    let rises = if night { 18 * 60 } else { 6 * 60 };
    (
        night,
        f64::from((minute + 24 * 60 - rises) % (24 * 60)) / f64::from(12 * 60),
    )
}

/// The minute `share` of the way from `from` to `to`, going the shorter way round the day.
fn between(from: u32, to: u32, share: f64) -> u32 {
    let ahead = (i64::from(to) - i64::from(from) + 12 * 60).rem_euclid(24 * 60) - 12 * 60;
    let gone = (ahead as f64 * share).round() as i64;
    (i64::from(from) + gone).rem_euclid(24 * 60) as u32
}

fn clock_of(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn minute_of(time: &TheirTime) -> u32 {
    let rises = if time.night { 18 * 60 } else { 6 * 60 };
    (rises + (time.arc * f64::from(12 * 60)).round() as u32) % (24 * 60)
}

/// The age a birthday that is `today` makes them: `Some(None)` when the year isn't known.
fn turning(birthday: Option<Birthday>, today: NaiveDate) -> Option<Option<i32>> {
    let (next, age) = logic::next_birthday(birthday?, today)?;
    (next == today).then_some(age)
}

/// "14 May 1988", or "14 May" for a card that doesn't say the year.
fn day(birthday: Birthday) -> Option<String> {
    // A leap year, so that 29 February has a name.
    let date =
        NaiveDate::from_ymd_opt(birthday.year.unwrap_or(2000), birthday.month, birthday.day)?;
    let form = if birthday.year.is_some() {
        "%-d %B %Y"
    } else {
        "%-d %B"
    };
    Some(date.format(form).to_string())
}

/// The first address Mail will take: an address and nothing else.
pub(super) fn first_address(contact: &Contact) -> Option<&str> {
    contact
        .emails
        .iter()
        .map(|email| email.trim())
        .find(|email| writes_to(email))
}

/// Whether `email` is one address that Mail will take, by its rule (its `drafts.rs`): nothing that could be read as
/// a second address or as a name. Mail refuses the whole of what it is given for one entry it can't read.
fn writes_to(email: &str) -> bool {
    let part = |c: char| !c.is_whitespace() && !c.is_control() && !"<>(),;:\"".contains(c);
    let named = |c: char| c.is_alphanumeric() || c == '.' || c == '-';
    let numbered = |host: &str| {
        (host.strip_prefix('['))
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|inner| !inner.contains(['@', '[', ']']))
    };
    logic::valid_email(email)
        && email.chars().all(part)
        && (email.split_once('@'))
            .is_some_and(|(_, host)| numbered(host) || host.chars().all(named))
}

/// Opens Mail writing to `address`: the address is all it is given, and nothing is sent.
pub(super) fn write_to(address: &str) {
    launch::run_later("contacts", &["autark-mail", &format!("--to={address}")]);
}

/// The groups the person at `url` is in.
fn groups_of(me: &Contacts, url: &str) -> Vec<String> {
    let groups = me.backend.groups();
    let theirs = groups
        .into_iter()
        .filter(|group| group.members.iter().any(|member| member == url));
    theirs.map(|group| group.name).collect()
}

/// The card: face, name, organisation, groups, their hour, and what can be done with them.
fn hero(me: &Rc<Contacts>, stored: &Stored) -> gtk::Widget {
    let contact = &stored.contact;
    let now = logic::now();
    let time = theirtime::of(contact, now.with_timezone(&Utc));
    let theirs = time.as_ref().map(minute_of);
    let last = me.card.last.replace(Some((stored.url.clone(), theirs)));
    let turns = turning(contact.birthday, now.date_naive());

    let night = time.as_ref().is_some_and(|time| time.night);
    let light = Rc::new(Light {
        minute: Cell::new(theirs.unwrap_or_default()),
        night: Cell::new(f64::from(u8::from(night))),
        room: Cell::new(ROOM.0),
    });
    night_sheet();

    let hero = gtk::Overlay::new();
    hero.add_css_class("hero");
    hero.set_overflow(gtk::Overflow::Hidden);
    if night {
        hero.add_css_class("night");
    }
    let sky = gtk::DrawingArea::builder()
        .content_height(TALL)
        .hexpand(true)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let (lit, birthday) = (light.clone(), turns.is_some());
    sky.set_draw_func(move |_, cr, width, height| {
        paint(cr, width.into(), height.into(), &lit, birthday);
    });
    theme::redraw_on_change(&sky);
    hero.set_child(Some(&sky));

    let picture = face(contact, FACE);
    let faces = gtk::Fixed::new();
    faces.set_valign(gtk::Align::Start);
    faces.put(&picture, 0.0, 0.0);
    if birthday {
        faces.put(&cake(&light), 64.0, 62.0);
    }

    let who = gtk::Box::new(gtk::Orientation::Vertical, 4);
    who.set_margin_top(4);
    who.set_hexpand(true);
    let name = ink(&logic::title(contact), "hero-name");
    name.set_selectable(true);
    name.set_wrap(true);
    name.set_wrap_mode(pango::WrapMode::WordChar);
    name.set_lines(2);
    who.append(&name);
    // With no name the organisation is the name, said above.
    if !contact.organisation.is_empty() && !contact.name.trim().is_empty() {
        who.append(&ink(&contact.organisation, "hero-org"));
    }
    if let Some(age) = turns {
        let turns = age.map_or_else(
            || "Birthday today".to_owned(),
            |age| format!("Turns {age} today"),
        );
        who.append(&ink(&turns, "hero-org"));
    }
    let in_groups = groups_of(me, &stored.url);
    if !in_groups.is_empty() {
        let chips = gtk::FlowBox::new();
        chips.set_selection_mode(gtk::SelectionMode::None);
        chips.set_column_spacing(6);
        chips.set_row_spacing(6);
        chips.set_max_children_per_line(8);
        chips.set_margin_top(4);
        chips.set_halign(gtk::Align::Start);
        for group in in_groups {
            let chip = gtk::Label::builder()
                .label(&group)
                .ellipsize(pango::EllipsizeMode::End)
                .css_classes(["ink", "hero-chip"])
                .build();
            chips.append(&chip);
            if let Some(slot) = chip.parent() {
                slot.set_focusable(false);
                slot.set_halign(gtk::Align::Start);
            }
        }
        who.append(&chips);
    }

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    head.append(&faces);
    head.append(&who);
    let actions = actions(me, stored, &light);
    actions.set_valign(gtk::Align::End);
    actions.set_vexpand(true);
    let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
    left.set_hexpand(true);
    left.append(&head);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.append(&left);
    let hour = time.map(|time| Hour::new(&light, &time));
    if let Some(hour) = &hour {
        left.append(&hour.line);
        row.append(&hour.arc);
    }
    left.append(&actions);
    hero.add_overlay(&row);

    arrange(
        !me.is_narrow(),
        &sky,
        &row,
        &light,
        hour.as_ref().map(|hour| (&hour.arc, &hour.line)),
    );
    let parts = (
        row.downgrade(),
        light.clone(),
        hour.as_ref()
            .map(|hour| (hour.arc.clone(), hour.line.clone())),
    );
    sky.connect_resize(move |sky, width, _| {
        let (sky, parts) = (sky.downgrade(), parts.clone());
        // Once this size is given out: what is shown can't change while it is being.
        glib::idle_add_local_once(move || {
            let (row, light, hour) = parts;
            if let (Some(sky), Some(row)) = (sky.upgrade(), row.upgrade()) {
                let hour = hour.as_ref().map(|(arc, line)| (arc, line));
                arrange(width >= ARC_NEEDS, &sky, &row, &light, hour);
            }
        });
    });

    if let Some(hour) = hour {
        let turned = Rc::new(Turned {
            hero: hero.downgrade(),
            sky,
            light,
            hour,
        });
        // From the hour of the card before, or from yours.
        let another = last.as_ref().is_none_or(|(url, _)| *url != stored.url);
        if another && motion::enabled() {
            let mine = now.hour() * 60 + now.minute();
            let from = last.and_then(|(_, minute)| minute).unwrap_or(mine);
            turn(&hero, &turned, &actions, &faces, &picture, from);
        }
        keep_time(&hero, turned, stored.contact.clone());
    }
    hero.upcast()
}

/// Lays the card out for the width it has: their hour on an arc beside the name, or on a line under it.
fn arrange(
    wide: bool,
    sky: &gtk::DrawingArea,
    row: &gtk::Box,
    light: &Light,
    hour: Option<(&gtk::Overlay, &gtk::Box)>,
) {
    let room = if wide { ROOM.0 } else { ROOM.1 };
    light.room.set(room);
    row.set_margin_top(room);
    row.set_margin_bottom(room);
    row.set_margin_start(room);
    row.set_margin_end(room);
    if let Some((arc, line)) = hour {
        arc.set_visible(wide);
        line.set_visible(!wide);
    }
    sky.set_content_height(if wide || hour.is_none() {
        TALL
    } else {
        TALL_WITH_LINE
    });
    sky.queue_draw();
}

/// The card's sky: by day or by night as their hour has it, a glow on their birthday and a ring behind the face.
fn paint(cr: &gtk::cairo::Context, width: f64, height: f64, light: &Light, birthday: bool) {
    let night = light.night.get();
    if night < 1.0 {
        theirtime::sky(cr, width, height, false);
    }
    if night > 0.0 {
        cr.push_group();
        theirtime::sky(cr, width, height, true);
        if cr.pop_group_to_source().is_ok() {
            cr.paint_with_alpha(night).ok();
        }
    }
    let palette = theirtime::lit(light.dark());
    let middle = f64::from(light.room.get()) + f64::from(FACE) / 2.0;
    if birthday {
        cr.new_path();
        shade(cr, &palette.accent, 0.24);
        cr.arc(middle, middle, 53.0, 0.0, TAU);
        cr.fill().ok();
    }
    cr.new_path();
    kit::disc(
        cr,
        middle,
        middle,
        f64::from(FACE) / 2.0 + 2.0,
        &palette.bubble_line,
    );
}

/// Sets `colour` at `share` of its strength.
fn shade(cr: &gtk::cairo::Context, colour: &str, share: f64) {
    let rgba = gdk::RGBA::parse(colour).unwrap_or(gdk::RGBA::TRANSPARENT);
    cr.set_source_rgba(
        rgba.red().into(),
        rgba.green().into(),
        rgba.blue().into(),
        f64::from(rgba.alpha()) * share,
    );
}

/// The cake on the face of somebody whose day it is.
fn cake(light: &Rc<Light>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(28)
        .content_height(28)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let light = light.clone();
    area.set_draw_func(move |_, cr, _, _| {
        let palette = theirtime::lit(light.dark());
        kit::disc(cr, 14.0, 14.0, 14.0, &palette.accent);
        cr.translate(5.0, 5.0);
        kit::source(cr, &palette.on_accent);
        kit::stroke(cr, CAKE, 18.0);
    });
    area
}

/// Their hour on the card, both ways it is shown.
struct Hour {
    /// The arc the sun or the moon goes over, with the time in it.
    arc: gtk::Overlay,
    dial: gtk::DrawingArea,
    clock: gtk::Label,
    compared: gtk::Label,
    /// The same on one line, for a narrow card.
    line: gtk::Box,
    glyph: gtk::DrawingArea,
    short: gtk::Label,
    words: gtk::Label,
}

impl Hour {
    fn new(light: &Rc<Light>, time: &TheirTime) -> Self {
        let dial = gtk::DrawingArea::builder()
            .content_width(208)
            .content_height(168)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let lit = light.clone();
        dial.set_draw_func(move |_, cr, _, _| arc(cr, &lit));
        theme::redraw_on_change(&dial);

        let arc = gtk::Overlay::new();
        arc.add_css_class("dial");
        arc.set_valign(gtk::Align::Start);
        arc.set_child(Some(&dial));
        let centred = |text: &str, class: &str, top: i32| {
            let label = gtk::Label::new(Some(text));
            label.add_css_class("ink");
            label.add_css_class(class);
            label.set_halign(gtk::Align::Center);
            label.set_valign(gtk::Align::Start);
            label.set_margin_top(top);
            label.set_ellipsize(pango::EllipsizeMode::End);
            arc.add_overlay(&label);
            label
        };
        let clock = centred(&time.clock, "clock", 46);
        centred(&time.place, "place", 90);
        let compared = centred(&time.compared, "compared", 122);

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("hero-line");
        line.set_margin_top(12);
        let lit = light.clone();
        let glyph = gtk::DrawingArea::builder()
            .content_width(18)
            .content_height(18)
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        glyph.set_draw_func(move |_, cr, _, _| {
            let (moon, _) = on_arc(lit.minute.get());
            kit::source(cr, &theirtime::lit(lit.dark()).text);
            kit::stroke(cr, if moon { MOON } else { SUN }, 18.0);
        });
        theme::redraw_on_change(&glyph);
        let short = gtk::Label::new(Some(&time.clock));
        short.add_css_class("ink");
        short.add_css_class("line-clock");
        let words = ink(
            &format!("{}, {}", time.place, in_a_line(&time.compared)),
            "compared",
        );
        line.append(&glyph);
        line.append(&short);
        line.append(&words);
        Self {
            arc,
            dial,
            clock,
            compared,
            line,
            glyph,
            short,
            words,
        }
    }
}

/// "Same time as you" after the city reads on as a sentence.
fn in_a_line(compared: &str) -> String {
    compared.replace("Same", "same")
}

/// The arc, the part of it gone over, the horizon, and the sun or the moon where it is now.
fn arc(cr: &gtk::cairo::Context, light: &Light) {
    let palette = theirtime::lit(light.dark());
    let (moon, at) = on_arc(light.minute.get());
    let (x, y, radius) = (104.0, 112.0, 92.0);
    cr.set_line_width(2.0);
    shade(cr, &palette.sys_blue, 0.4);
    cr.new_path();
    cr.arc(x, y, radius, PI, TAU);
    cr.stroke().ok();
    shade(cr, &palette.sys_blue, 1.0);
    cr.new_path();
    cr.arc(x, y, radius, PI, PI + PI * at);
    cr.stroke().ok();
    cr.set_line_width(1.0);
    shade(cr, &palette.text2, 0.6);
    cr.move_to(2.0, y + 0.5);
    cr.line_to(206.0, y + 0.5);
    cr.stroke().ok();
    let angle = PI * (1.0 - at);
    let (bx, by) = (x + radius * angle.cos(), y - radius * angle.sin());
    cr.new_path();
    shade(cr, &palette.shadow, 0.12);
    cr.arc(bx, by + 2.0, 15.0, 0.0, TAU);
    cr.fill().ok();
    // The surface first, so that the arc doesn't show through the glass.
    kit::disc(cr, bx, by, 14.0, &palette.surface);
    kit::disc(cr, bx, by, 14.0, &palette.bubble);
    shade(cr, &palette.bubble_line, 1.0);
    cr.new_path();
    cr.arc(bx, by, 14.0, 0.0, TAU);
    cr.stroke().ok();
    cr.save().ok();
    cr.translate(bx - 9.0, by - 9.0);
    kit::source(cr, &palette.text);
    cr.new_path();
    kit::stroke(cr, if moon { MOON } else { SUN }, 18.0);
    cr.restore().ok();
}

/// A card with an hour, for what changes it: the turn to their hour, and the minute.
struct Turned {
    hero: glib::WeakRef<gtk::Overlay>,
    sky: gtk::DrawingArea,
    light: Rc<Light>,
    hour: Hour,
}

impl Turned {
    /// Shows `minute`, with `night` of the sky night's.
    fn show(&self, minute: u32, night: f64) {
        self.light.minute.set(minute);
        self.light.night.set(night);
        if let Some(hero) = self.hero.upgrade() {
            if self.light.dark() {
                hero.add_css_class("night");
            } else {
                hero.remove_css_class("night");
            }
            redraw(hero.upcast_ref());
        }
        let clock = clock_of(minute);
        self.hour.clock.set_text(&clock);
        self.hour.short.set_text(&clock);
        self.sky.queue_draw();
        self.hour.dial.queue_draw();
        self.hour.glyph.queue_draw();
    }
}

/// Draws every drawing under `widget` again: the face's ring, the cake and the dots are in the card's own light.
fn redraw(widget: &gtk::Widget) {
    if widget.is::<gtk::DrawingArea>() {
        widget.queue_draw();
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        redraw(&next);
        child = next.next_sibling();
    }
}

/// The light turns to their hour: the clock runs there from `from`, the sky crossing from day to night with it, the
/// face grows into its place and the buttons come last. Cut short where the card goes off the screen.
fn turn(
    hero: &gtk::Overlay,
    turned: &Rc<Turned>,
    actions: &gtk::Box,
    faces: &gtk::Fixed,
    picture: &gtk::Widget,
    from: u32,
) {
    let to = turned.light.minute.get();
    let (from_night, to_night) = (
        f64::from(u8::from(on_arc(from).0)),
        turned.light.night.get(),
    );
    let step = {
        let (turned, actions) = (turned.clone(), actions.downgrade());
        Rc::new(move |share: f64| {
            let gone = motion::ease(share);
            if from != to {
                turned.show(
                    between(from, to, gone),
                    from_night + (to_night - from_night) * gone,
                );
                let arrived = ((gone - 0.7) / 0.3).clamp(0.0, 1.0);
                turned.hour.compared.set_opacity(arrived);
                turned.hour.words.set_opacity(arrived);
                if let Some(actions) = actions.upgrade() {
                    actions.set_opacity(arrived);
                }
            }
        })
    };
    step(0.0);
    let clock = motion::Drive::default();
    let (run, mut begun) = (step.clone(), None);
    clock.start(hero, move |frame| {
        let begun = *begun.get_or_insert(frame);
        let share = ((frame - begun) as f64 / CLOCK_RUNS).min(1.0);
        run(share);
        share < 1.0
    });

    // From the size of the face in the list.
    let mut size =
        motion::SpringValue::new(motion::SPRING_OPEN, 32.0 / f64::from(FACE)).with_precision(0.001);
    size.go(1.0);
    grow(faces, picture, size.value());
    let growing = motion::Drive::default();
    let (weak_faces, weak_picture) = (faces.downgrade(), picture.downgrade());
    growing.start(faces, move |frame| {
        size.step(frame);
        if let (Some(faces), Some(picture)) = (weak_faces.upgrade(), weak_picture.upgrade()) {
            grow(&faces, &picture, size.value());
        }
        size.running()
    });

    let (faces, picture) = (faces.downgrade(), picture.downgrade());
    hero.connect_unmap(move |_| {
        step(1.0);
        clock.stop();
        growing.stop();
        if let (Some(faces), Some(picture)) = (faces.upgrade(), picture.upgrade()) {
            grow(&faces, &picture, 1.0);
        }
    });
}

/// The face at `size` of its full size, about its middle.
fn grow(faces: &gtk::Fixed, picture: &gtk::Widget, size: f64) {
    let size = size as f32;
    let shift = (1.0 - size) * FACE as f32 / 2.0;
    let transform = gsk::Transform::new()
        .translate(&graphene::Point::new(shift, shift))
        .scale(size, size);
    faces.set_child_transform(picture, Some(&transform));
}

/// Reads their clock again as each minute turns, only while the card is on screen.
fn keep_time(hero: &gtk::Overlay, turned: Rc<Turned>, contact: Contact) {
    let ticking: Rc<RefCell<Option<glib::JoinHandle<()>>>> = Rc::default();
    let stop = ticking.clone();
    hero.connect_map(move |_| {
        let (turned, contact) = (turned.clone(), contact.clone());
        let tick = glib::spawn_future_local(async move {
            loop {
                let wait = 60 - u64::from(logic::now().second().min(59));
                glib::timeout_future(Duration::from_secs(wait)).await;
                let now = logic::now().with_timezone(&Utc);
                if let Some(time) = theirtime::of(&contact, now) {
                    turned.hour.compared.set_text(&time.compared);
                    turned.hour.words.set_text(&format!(
                        "{}, {}",
                        time.place,
                        in_a_line(&time.compared)
                    ));
                    turned.show(minute_of(&time), f64::from(u8::from(time.night)));
                }
            }
        });
        if let Some(before) = ticking.replace(Some(tick)) {
            before.abort();
        }
    });
    hero.connect_unmap(move |_| {
        if let Some(tick) = stop.take() {
            tick.abort();
        }
    });
}

/// The card's own colours by night, for what a stylesheet draws: the words and the buttons.
fn night_sheet() {
    thread_local! {
        static SHEET: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let dark = theirtime::lit(true);
    let css = format!(
        "window.contacts .hero.night .ink {{ color: {text}; }}
window.contacts .hero.night .hero-chip,
window.contacts .hero.night .hero-line {{ background-color: {bubble}; border-color: {line}; }}
window.contacts .hero.night button.glass,
window.contacts .hero.night menubutton.glass > button {{ background-color: {bubble}; border-color: {line}; color: {text}; }}
window.contacts .hero.night button.primary {{ background-color: {accent}; color: {on_accent}; }}",
        text = dark.text,
        bubble = dark.bubble,
        line = dark.bubble_line,
        accent = dark.accent,
        on_accent = dark.on_accent,
    );
    SHEET.with_borrow_mut(|sheet| {
        let sheet = sheet.get_or_insert_with(|| {
            let sheet = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &display,
                &sheet,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
            );
            sheet
        });
        sheet.load_from_string(&css);
    });
}

/// Email, Edit and the rest, on the card.
fn actions(me: &Rc<Contacts>, stored: &Stored, light: &Rc<Light>) -> gtk::Box {
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if let Some(address) = first_address(&stored.contact) {
        let email = gtk::Button::with_label("Email");
        email.add_css_class("primary");
        let address = address.to_owned();
        email.connect_clicked(move |_| write_to(&address));
        actions.append(&email);
    }
    let edit = gtk::Button::with_label("Edit");
    edit.add_css_class("glass");
    let (weak, shown) = (Rc::downgrade(me), stored.clone());
    edit.connect_clicked(move |_| {
        if let Some(me) = weak.upgrade() {
            editor::edit(&me, Some(shown.clone()));
        }
    });
    actions.append(&edit);
    actions.append(&more(me, stored, light));
    actions
}

/// A line of the card's menu.
fn entry(text: &str) -> gtk::Button {
    let words = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let button = gtk::Button::builder()
        .child(&words)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(text)]);
    button
}

/// The three dots: Add to group, Copy contact and Delete.
fn more(me: &Rc<Contacts>, stored: &Stored, light: &Rc<Light>) -> gtk::MenuButton {
    let popover = gtk::Popover::builder().has_arrow(false).build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("card-menu");
    let down = popover.downgrade();
    let close = move || {
        if let Some(popover) = down.upgrade() {
            popover.popdown();
        }
    };
    // The line is there once a person can be put in a group.
    if let Some(menu) = groups::menu(me, stored) {
        let add = entry("Add to group");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let words = gtk::Label::builder()
            .label("Add to group")
            .xalign(0.0)
            .hexpand(true)
            .build();
        line.append(&words);
        line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        add.set_child(Some(&line));
        let beside = gtk::Popover::builder()
            .has_arrow(false)
            .position(gtk::PositionType::Right)
            .child(&menu)
            .build();
        beside.set_parent(&add);
        let weak = beside.downgrade();
        add.connect_clicked(move |_| {
            if let Some(beside) = weak.upgrade() {
                beside.popup();
            }
        });
        add.connect_destroy(move |_| beside.unparent());
        column.append(&add);
    }
    let copy = entry("Copy contact");
    let (text, done) = (as_text(&stored.contact), close.clone());
    copy.connect_clicked(move |button| {
        button.clipboard().set_text(&text);
        // The menu closes, so the word is said over the card, where nothing is drawn of it.
        let hero = button.ancestor(gtk::Overlay::static_type());
        if let Some(hero) = hero.and_downcast::<gtk::Overlay>() {
            let said = alert("Copied");
            said.set_opacity(0.0);
            said.set_can_target(false);
            hero.add_overlay(&said);
            glib::timeout_add_local_once(COPIED_FOR, move || hero.remove_overlay(&said));
        }
        done();
    });
    column.append(&copy);
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let delete = entry("Delete…");
    delete.add_css_class("destructive");
    let (weak, shown) = (Rc::downgrade(me), stored.clone());
    delete.connect_clicked(move |_| {
        close();
        if let Some(me) = weak.upgrade() {
            ask_delete(&me, &shown);
        }
    });
    column.append(&delete);
    popover.set_child(Some(&column));
    // Not twice: while the server is being asked, the line waits for its answer.
    let (weak, url) = (Rc::downgrade(me), stored.url.clone());
    popover.connect_show(move |_| {
        if let Some(me) = weak.upgrade() {
            delete.set_sensitive(!me.card.deleting.borrow().contains(&url));
        }
    });

    let light = light.clone();
    let dots = drawn(DOTS, 18, move || theirtime::lit(light.dark()).text);
    let more = gtk::MenuButton::builder()
        .child(&dots)
        .popover(&popover)
        .tooltip_text("More")
        .css_classes(["glass"])
        .build();
    more.update_property(&[gtk::accessible::Property::Label("More")]);
    more
}

/// The card as text, for pasting somewhere else.
fn as_text(contact: &Contact) -> String {
    let mut lines = vec![logic::title(contact)];
    if !contact.organisation.is_empty() && contact.organisation != lines[0] {
        lines.push(contact.organisation.clone());
    }
    lines.extend(contact.emails.iter().cloned());
    lines.extend(contact.phones.iter().cloned());
    lines.extend(contact.address.as_ref().map(|address| address.line()));
    // A card with no name is headed by one of its own values, which is not said twice.
    let mut said = HashSet::new();
    lines.retain(|line| !line.is_empty() && said.insert(line.clone()));
    lines.join("\n")
}

/// The address book the card at `url` is in, and its account's name.
fn book_of(books: &[Book], url: &str) -> Option<(String, String)> {
    let holds = |book: &&Book| book.contacts.iter().any(|stored| stored.url == url);
    let book = books.iter().find(holds)?;
    Some((list::book_label(book), book.account_name.clone()))
}

/// Asks before a card is deleted. Cancel has the keyboard, and is what Enter and Escape answer.
fn ask_delete(me: &Rc<Contacts>, stored: &Stored) {
    let books = me.backend.snapshot();
    let book = book_of(&books, &stored.url)
        .map_or_else(|| "its address book".to_owned(), |(book, _)| book);
    let question = kit::question(&me.window, "Delete this contact?");
    let picture = face(&stored.contact, 48);
    picture.set_halign(gtk::Align::Center);
    question.art(&picture);
    question.text(&format!(
        "{} is removed from {book} and from every device that shares it. This can’t be undone.",
        logic::title(&stored.contact)
    ));
    let go = question.button("Delete");
    go.add_css_class("destructive");
    if let Some(content) = question.window.child() {
        centre(&content);
    }
    if let Some(buttons) = go.parent() {
        buttons.set_halign(gtk::Align::Center);
    }
    let (weak, shown) = (Rc::downgrade(me), stored.clone());
    let window = question.window.downgrade();
    go.connect_clicked(move |_| {
        // One press, one delete.
        let Some(window) = window.upgrade().filter(|window| window.is_visible()) else {
            return;
        };
        window.close();
        if let Some(me) = weak.upgrade() {
            delete(&me, &shown);
        }
    });
    question.show(&question.cancel);
}

/// The question's words stand in its middle, under the face.
pub(super) fn centre(widget: &gtk::Widget) {
    if widget.is::<gtk::Button>() {
        return;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        label.set_xalign(0.5);
        label.set_justify(gtk::Justification::Center);
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        centre(&next);
        child = next.next_sibling();
    }
}

/// Deletes the card that was asked about, at the version that was asked about.
fn delete(me: &Rc<Contacts>, shown: &Stored) {
    if !me.card.deleting.borrow_mut().insert(shown.url.clone()) {
        return;
    }
    me.card.failed.take();
    let account = book_of(&me.backend.snapshot(), &shown.url)
        .map_or_else(|| "The server".to_owned(), |(_, account)| account);
    let (me, shown) = (me.clone(), shown.clone());
    glib::spawn_future_local(async move {
        let (backend, asked) = (me.backend.clone(), shown.clone());
        let answer = blocking::unblock(move || backend.delete_shown(&asked.url, &asked.etag)).await;
        me.card.deleting.borrow_mut().remove(&shown.url);
        let Err(why) = answer else {
            me.draw();
            return;
        };
        *me.card.failed.borrow_mut() = Some(Failed {
            url: shown.url,
            etag: shown.etag,
            title: notice_title(&logic::title(&shown.contact), &why),
            why: not_deleted(&account, &why),
        });
        me.draw();
        // The answer may have been lost on its way back: what the server holds now is what the list shows.
        me.sync();
    });
}

/// The line over [`not_deleted`]'s.
fn notice_title(name: &str, why: &str) -> String {
    if logic::answer_lost(why) {
        format!("{name} may still be there")
    } else {
        format!("{name} wasn’t deleted")
    }
}

/// Why a card is still there, in plain words.
fn not_deleted(account: &str, why: &str) -> String {
    if why == backend::CHANGED {
        return "It was changed somewhere else. Nothing was deleted.".to_owned();
    }
    if logic::answer_lost(why) {
        return format!("{account} didn’t answer, so it may or may not be deleted.");
    }
    let said = if why.contains("ServiceUnknown") || why.contains("NameHasNoOwner") {
        "Accounts isn’t running.".to_owned()
    } else if why.contains("the server answered 401") {
        format!("{account} refused the sign-in.")
    } else if why.contains("the server answered") {
        format!("{account} refused.")
    } else if autark_accounts::secrets::is_locked(why) {
        logic::plain_error(why)
    } else if why.starts_with(&format!("{account}: ")) {
        format!("{account} couldn’t be signed in to.")
    } else if why.contains("holds more than") {
        "Its file on the server holds more than this contact.".to_owned()
    } else if logic::unreached(why) {
        format!("Can’t reach {account}.")
    } else {
        format!("{}.", logic::plain_error(why).trim_end_matches('.'))
    };
    format!("{said} Nothing has changed.")
}

/// What is said over a card that wasn't deleted, with the way to try again.
fn notice(me: &Rc<Contacts>, stored: &Stored) -> Option<gtk::Widget> {
    let failed = me.card.failed.borrow();
    let failed = failed.as_ref().filter(|failed| failed.url == stored.url)?;
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.set_hexpand(true);
    let line = |text: &str, class: &str| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes([class])
            .build();
        words.append(&label);
    };
    line(&failed.title, "notice-title");
    line(&failed.why, "notice-body");
    let again = gtk::Button::with_label("Try again");
    again.add_css_class("primary");
    again.set_valign(gtk::Align::Center);
    let (weak, shown, asked) = (Rc::downgrade(me), stored.clone(), failed.etag.clone());
    again.connect_clicked(move |_| {
        let Some(me) = weak.upgrade() else { return };
        // A card that has changed since is asked about afresh.
        if shown.etag == asked {
            delete(&me, &shown);
        } else {
            ask_delete(&me, &shown);
        }
    });
    let notice = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .accessible_role(gtk::AccessibleRole::Alert)
        .css_classes(["card-notice"])
        .build();
    notice.append(&kit::sign(WARN, 20, |palette| &palette.warning));
    notice.append(&words);
    notice.append(&again);
    Some(notice.upcast())
}

/// A heading over the rows of one kind.
fn section(me: &Contacts, title: &str) -> gtk::Box {
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .accessible_role(gtk::AccessibleRole::Heading)
        .css_classes(["card-heading"])
        .build();
    me.detail.append(&heading);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("card-rows");
    rows.set_overflow(gtk::Overflow::Hidden);
    me.detail.append(&rows);
    rows
}

/// One value with its sign, what it is under it or beside it, and what a pointed-at or focused row offers.
struct Line {
    row: gtk::Box,
    value: gtk::Label,
    kind: gtk::Label,
    offers: gtk::Box,
}

impl Line {
    fn new(glyph: &'static str, text: &str, note: &str, kind: &str) -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        row.add_css_class("card-row");
        row.append(&kit::sign(glyph, 18, |palette| &palette.text));
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let value = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .selectable(true)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["value"])
            .build();
        words.append(&value);
        if !note.is_empty() {
            row.add_css_class("two");
            let note = gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .css_classes(["note"])
                .build();
            words.append(&note);
        }
        row.append(&words);
        let tail = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        // The server's own word for it, which is as long as its writer made it.
        let kind = gtk::Label::builder()
            .label(kind)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(24)
            .css_classes(["kind"])
            .build();
        kind.set_visible(!kind.text().is_empty());
        tail.append(&kind);
        let offers = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        offers.set_valign(gtk::Align::Center);
        offers.set_visible(false);
        tail.append(&offers);
        row.append(&tail);
        Self {
            row,
            value,
            kind,
            offers,
        }
    }

    /// Copy, and Email where `address` is one to write to, shown while the row is pointed at or has the keyboard.
    fn offer(&self, text: &str, address: bool) {
        let copied = Rc::new(Cell::new(false));
        let (over, within) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let show = {
            let (offers, copied) = (self.offers.downgrade(), copied.clone());
            let (over, within) = (over.clone(), within.clone());
            Rc::new(move || {
                if let Some(offers) = offers.upgrade() {
                    offers.set_visible((over.get() || within.get()) && !copied.get());
                }
            })
        };
        let pointer = gtk::EventControllerMotion::new();
        let (at, again) = (over.clone(), show.clone());
        pointer.connect_enter(move |_, _, _| {
            at.set(true);
            again();
        });
        let (at, again) = (over, show.clone());
        pointer.connect_leave(move |_| {
            at.set(false);
            again();
        });
        self.row.add_controller(pointer);
        let keys = gtk::EventControllerFocus::new();
        let (at, again) = (within.clone(), show.clone());
        keys.connect_enter(move |_| {
            at.set(true);
            again();
        });
        let (at, again) = (within, show.clone());
        keys.connect_leave(move |_| {
            at.set(false);
            again();
        });
        self.row.add_controller(keys);

        let copy = gtk::Button::with_label("Copy");
        copy.update_property(&[gtk::accessible::Property::Label(&format!("Copy {text}"))]);
        let said = alert("Copied");
        said.add_css_class("kind");
        said.add_css_class("copied");
        said.set_visible(false);
        if let Some(tail) = self.kind.parent().and_downcast::<gtk::Box>() {
            tail.insert_child_after(&said, Some(&self.kind));
        }
        let (value, kind) = (self.value.downgrade(), self.kind.downgrade());
        let whole = text.to_owned();
        copy.connect_clicked(move |button| {
            let (Some(value), Some(kind)) = (value.upgrade(), kind.upgrade()) else {
                return;
            };
            button.clipboard().set_text(&whole);
            // The keyboard stays on the row as its buttons give way, with none of its words lit.
            value.grab_focus();
            value.select_region(0, 0);
            copied.set(true);
            show();
            // "Copied" stands in the label's place, and is read out as it appears.
            kind.set_visible(false);
            said.set_visible(true);
            let (copied, show) = (copied.clone(), show.clone());
            let (said, kind) = (said.downgrade(), kind.downgrade());
            glib::timeout_add_local_once(COPIED_FOR, move || {
                copied.set(false);
                if let (Some(said), Some(kind)) = (said.upgrade(), kind.upgrade()) {
                    said.set_visible(false);
                    kind.set_visible(!kind.text().is_empty());
                }
                show();
            });
        });
        self.offers.append(&copy);
        if address {
            let email = gtk::Button::with_label("Email");
            email.update_property(&[gtk::accessible::Property::Label(&format!("Email {text}"))]);
            let address = text.trim().to_owned();
            email.connect_clicked(move |_| write_to(&address));
            self.offers.append(&email);
        }
    }
}

/// Email and Phone: each value with the label the server gave it (Work, Mobile, Home), if any.
fn reach(me: &Contacts, contact: &Contact) {
    let kinds = [
        ("Email", MAIL, &contact.emails, &contact.email_heads, true),
        ("Phone", CALL, &contact.phones, &contact.phone_heads, false),
    ];
    for (title, glyph, values, heads, mail) in kinds {
        if values.is_empty() {
            continue;
        }
        let rows = section(me, title);
        for (at, value) in values.iter().enumerate() {
            let kind = heads.get(at).map_or_else(String::new, |head| label(head));
            let line = Line::new(glyph, value, "", &kind);
            line.offer(value, mail && writes_to(value.trim()));
            rows.append(&line.row);
        }
    }
}

/// About: the address, the birthday and the notes.
fn about(me: &Contacts, contact: &Contact) {
    let address = contact.address.as_ref().map(|address| address.line());
    let known = [
        (PIN, address.filter(|line| !line.is_empty()), "Address"),
        (CAKE, contact.birthday.and_then(day), "Birthday"),
        (
            NOTE,
            Some(contact.note.clone()).filter(|note| !note.is_empty()),
            "Notes",
        ),
    ];
    if known.iter().all(|(_, value, _)| value.is_none()) {
        return;
    }
    let rows = section(me, "About");
    for (glyph, value, what) in known {
        if let Some(value) = value {
            rows.append(&Line::new(glyph, &value, what, "").row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_pim::vcard::Address;

    fn stored(etag: &str, contact: Contact) -> Stored {
        Stored {
            url: "http://localhost/book/ada".to_owned(),
            etag: etag.to_owned(),
            contact,
        }
    }

    fn book(cards: Vec<Stored>) -> Book {
        Book {
            account: "work".to_owned(),
            account_name: "Work".to_owned(),
            url: "http://localhost/book".to_owned(),
            name: "Contacts".to_owned(),
            contacts: cards,
        }
    }

    fn born(year: Option<i32>, month: u32, day: u32) -> Birthday {
        Birthday { year, month, day }
    }

    #[test]
    fn the_sun_has_the_day_and_the_moon_the_night() {
        assert_eq!(on_arc(6 * 60), (false, 0.0));
        assert_eq!(on_arc(12 * 60), (false, 0.5));
        assert_eq!(on_arc(18 * 60), (true, 0.0));
        assert_eq!(on_arc(0), (true, 0.5));
        // The minute their time was worked out from comes back out of it.
        for minute in 0..24 * 60 {
            let (night, arc) = on_arc(minute);
            let time = TheirTime {
                place: String::new(),
                clock: String::new(),
                night,
                arc,
                ahead: 0,
                compared: String::new(),
            };
            assert_eq!(minute_of(&time), minute);
        }
    }

    #[test]
    fn the_clock_turns_the_shorter_way_round() {
        assert_eq!(clock_of(between(23 * 60, 60, 0.5)), "00:00");
        assert_eq!(clock_of(between(60, 23 * 60, 0.5)), "00:00");
        assert_eq!(clock_of(between(10 * 60 + 20, 2 * 60 + 20, 0.0)), "10:20");
        assert_eq!(clock_of(between(10 * 60 + 20, 2 * 60 + 20, 1.0)), "02:20");
    }

    #[test]
    fn a_birthday_is_said_with_the_age_only_on_the_day() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!(
            turning(Some(born(Some(1996), 12, 28)), today),
            Some(Some(30))
        );
        assert_eq!(turning(Some(born(None, 12, 28)), today), Some(None));
        assert_eq!(turning(Some(born(Some(1996), 12, 29)), today), None);
        assert_eq!(turning(None, today), None);
        assert_eq!(day(born(Some(1988), 5, 14)).as_deref(), Some("14 May 1988"));
        assert_eq!(day(born(None, 2, 29)).as_deref(), Some("29 February"));
        assert_eq!(day(Birthday::default()), None);
    }

    #[test]
    fn email_passes_only_an_address() {
        let contact = Contact {
            emails: [
                "nobody",
                "a@x.org,b@y.org",
                "a@x.org;b@y.org",
                "Ada <ada@x.org>",
                "a@x.org b@y.org",
                " ada@example.org ",
            ]
            .map(str::to_owned)
            .to_vec(),
            ..Contact::default()
        };
        assert_eq!(first_address(&contact), Some("ada@example.org"));
        assert_eq!(first_address(&Contact::default()), None);
        // Mail refuses a whole line for one entry it can't read, so what it refuses is left out.
        for refused in [
            "a(b)@x.org",
            "a:b@x.org",
            "ada@x_y.org",
            "ada@x@y.org",
            "a\u{7}@x.org",
        ] {
            assert!(!writes_to(refused), "{refused:?}");
        }
        assert!(writes_to("o'brien+tag@sub.example.co"));
    }

    #[test]
    fn the_question_names_the_book() {
        let shown = stored("1", Contact::default());
        let books = [book(vec![shown.clone()])];
        let (name, account) = book_of(&books, &shown.url).unwrap();
        assert_eq!(
            (name.as_str(), account.as_str()),
            ("Work — Contacts", "Work")
        );
        assert_eq!(book_of(&books, "elsewhere"), None);
    }

    #[test]
    fn a_delete_refused_before_it_was_sent_says_nothing_changed() {
        // Refused before anything is connected to.
        let auth = autark_pim::dav::Auth::Bearer("t".into());
        let why = autark_pim::dav::Dav::new(auth, "https://x.example/")
            .delete("https://y.example/ada.vcf", "1")
            .unwrap_err();
        let said = not_deleted("Work", &why);
        assert!(said.ends_with(" Nothing has changed."), "{said}");
        assert_eq!(notice_title("Ada", &why), "Ada wasn’t deleted");
    }

    #[test]
    fn why_a_card_is_still_there_is_said_plainly() {
        assert_eq!(
            not_deleted("Work", backend::CHANGED),
            "It was changed somewhere else. Nothing was deleted."
        );
        assert_eq!(
            not_deleted("Work", "http://x/ada.vcf: the server answered 403"),
            "Work refused. Nothing has changed."
        );
        assert_eq!(
            not_deleted("Work", "http://x/ada.vcf: timed out"),
            // The delete may have got there and only the answer been lost.
            "Work didn’t answer, so it may or may not be deleted."
        );
        assert_eq!(
            notice_title("Ada", "http://x/ada.vcf: timed out"),
            "Ada may still be there"
        );
        assert_eq!(
            notice_title("Ada", "http://x/ada.vcf: the server answered 403"),
            "Ada wasn’t deleted"
        );
        assert_eq!(notice_title("Ada", backend::CHANGED), "Ada wasn’t deleted");
        // None of these reached the server, or it said no.
        for (why, said) in [
            (
                "http://x/ada.vcf: the server answered 401",
                "Work refused the sign-in.",
            ),
            (
                "Work: org.freedesktop.DBus.Error.Failed: sign in again",
                "Work couldn’t be signed in to.",
            ),
            (
                "dav.x.org:443: Connection refused (os error 111)",
                "Can’t reach Work.",
            ),
            (
                "this file on the server holds more than this contact",
                "Its file on the server holds more than this contact.",
            ),
            (
                "the accounts service: org.freedesktop.DBus.Error.ServiceUnknown: gone",
                "Accounts isn’t running.",
            ),
        ] {
            assert_eq!(
                not_deleted("Work", why),
                format!("{said} Nothing has changed.")
            );
            assert_eq!(notice_title("Ada", why), "Ada wasn’t deleted", "{why}");
        }
    }

    #[test]
    fn a_copied_card_says_each_value_once() {
        let contact = Contact {
            emails: vec!["ada@example.org".to_owned()],
            phones: vec!["+44 20 7946 0000".to_owned()],
            address: Some(Address {
                city: "London".to_owned(),
                ..Address::default()
            }),
            note: "not for pasting".to_owned(),
            ..Contact::default()
        };
        assert_eq!(
            as_text(&contact),
            "ada@example.org\n+44 20 7946 0000\nLondon"
        );
    }
}

/// The card in a window, and the question before a delete. Needs a display and a throwaway HOME
/// (tests/look/pim.sh test contacts card::).
#[cfg(test)]
mod shown {
    use super::*;
    use crate::backend::Backend;
    use crate::pane_check as check;
    use std::sync::Arc;

    const ASKS: &str = "Delete this contact?";

    fn books(etag: &str) -> Vec<Book> {
        vec![Book {
            account: "work".to_owned(),
            account_name: "Work".to_owned(),
            url: "http://localhost/book".to_owned(),
            name: "Contacts".to_owned(),
            contacts: vec![Stored {
                url: "http://localhost/book/ada".to_owned(),
                etag: etag.to_owned(),
                contact: Contact {
                    name: "Ada Lovelace".to_owned(),
                    emails: vec!["ada@example.org".to_owned()],
                    ..Contact::default()
                },
            }],
        }]
    }

    fn open(id: &str) -> Rc<Contacts> {
        let app = check::frost_app(id, crate::css::SHEET);
        let me = Contacts::new(&app, Arc::new(Backend::default()));
        me.window.present();
        check::spin();
        me.backend.hold(books("1"));
        me.draw();
        let row = me.list.row_at_index(1).expect("a person");
        me.list.select_row(Some(&row));
        check::spin();
        me
    }

    /// The question, if it is up.
    fn question() -> Option<gtk::Window> {
        let windows = gtk::Window::list_toplevels();
        let windows = windows
            .into_iter()
            .filter_map(|window| window.downcast::<gtk::Window>().ok());
        windows
            .into_iter()
            .find(|window| window.is_visible() && window.title().as_deref() == Some(ASKS))
    }

    /// Every line of words shown under `root`.
    fn words(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        check::all(root.upcast_ref())
            .into_iter()
            .filter(|widget| widget.is_mapped())
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect()
    }

    fn button(window: &gtk::Window, label: &str) -> gtk::Button {
        check::all(window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label} button"))
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_card_keeps_its_width_beside_one_long_word() {
        let me = open("org.autark.Contacts.LongCardTest");
        let least = || me.window.measure(gtk::Orientation::Horizontal, -1).0;
        let before = least();
        let long = "Wwwwwwwwww".repeat(60);
        let mut books = books("2");
        let stored = &mut books[0].contacts[0];
        stored.contact.phones = vec!["+63 917 000 0000".to_owned()];
        stored.contact.phone_heads = vec![format!("TEL;TYPE={long}")];
        // A card that was not deleted, and whose account has one long word for a name.
        *me.card.failed.borrow_mut() = Some(Failed {
            url: stored.url.clone(),
            etag: "2".to_owned(),
            title: notice_title(&long, "x"),
            why: long.clone(),
        });
        me.backend.hold(books);
        me.draw();
        check::spin();
        let seen = words(&me.detail);
        assert!(seen.contains(&long), "the reason is shown: {seen:?}");
        assert!(least() < before + 100, "{before} then {}", least());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_card_asks_first_and_enter_and_escape_keep_it() {
        let me = open("org.autark.Contacts.CardTest");
        let seen = words(&me.detail);
        for word in ["Ada Lovelace", "ada@example.org", "Email"] {
            assert!(seen.contains(&word.to_owned()), "{word}: {seen:?}");
        }
        let shown = books("1")[0].contacts[0].clone();

        ask_delete(&me, &shown);
        check::spin();
        let asked = question().expect("the question");
        let cancel = button(&asked, "Cancel");
        assert_eq!(asked.default_widget(), Some(cancel.upcast()));
        let said = words(&asked).join(" ");
        assert!(said.contains("Work — Contacts"), "{said}");
        // Enter.
        asked.activate_default();
        check::spin();
        assert!(question().is_none());

        ask_delete(&me, &shown);
        check::spin();
        let asked = question().expect("the question again");
        let controllers = asked.observe_controllers();
        for at in 0..controllers.n_items() {
            if let Some(keys) = controllers
                .item(at)
                .and_downcast::<gtk::EventControllerKey>()
            {
                // Escape.
                keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&0xff1bu32, &0u32, &gdk::ModifierType::empty()],
                );
            }
        }
        check::spin();
        assert!(question().is_none());

        assert!(me.card.deleting.borrow().is_empty() && me.card.failed.borrow().is_none());
        assert_eq!(me.backend.snapshot()[0].contacts.len(), 1);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn copying_says_so_where_there_is_no_accessibility_bus() {
        // As in the sandbox, where asking GTK to announce it crashed.
        let me = open("org.autark.Contacts.CopyTest");
        let alerts = || {
            (check::all(me.window.upcast_ref()).into_iter())
                .filter(|widget| widget.is_mapped())
                .filter(|widget| widget.accessible_role() == gtk::AccessibleRole::Alert)
                .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
                .filter(|label| label.text() == "Copied")
                .count()
        };
        button(me.window.upcast_ref(), "Copy").emit_clicked();
        check::spin();
        assert_eq!(alerts(), 1);
        // The row takes the keyboard without lighting up its words.
        let lit = (check::all(me.window.upcast_ref()).into_iter())
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| label.selection_bounds().is_some())
            .count();
        assert_eq!(lit, 0);
        // A line of the menu holds its words as a label of its own.
        let line = (check::all(me.window.upcast_ref()).into_iter())
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| {
                let words = button.child().and_downcast::<gtk::Label>();
                words.is_some_and(|words| words.text() == "Copy contact")
            });
        line.expect("the menu's line").emit_clicked();
        check::spin();
        assert_eq!(alerts(), 2);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_card_that_changed_under_the_question_is_not_deleted() {
        let me = open("org.autark.Contacts.ChangedTest");
        let shown = books("1")[0].contacts[0].clone();
        ask_delete(&me, &shown);
        check::spin();
        me.backend.hold(books("2"));
        button(&question().expect("the question"), "Delete").emit_clicked();
        check::spin();
        let failed = me.card.failed.borrow();
        let failed = failed.as_ref().expect("said");
        assert_eq!(
            failed.why,
            "It was changed somewhere else. Nothing was deleted."
        );
        assert!(me.card.deleting.borrow().is_empty());
    }
}

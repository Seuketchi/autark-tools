//! What time it is where a person is, worked out on this computer from their address or their number's country code and
//! the system's zone list. Nothing is sent anywhere. Where a country has several clocks and no city says which, or there
//! is nothing to go on, there is no time: better none than a wrong one.

#![allow(dead_code)] // The entry calls of the pages that are still to come.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use autark_common::theme::{self, Design, Mode, Palette};
use autark_common::{kit, wallpaper};
use autark_pim::vcard::Contact;
use chrono::{DateTime, TimeDelta, Timelike, Utc};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::{Contacts, face};
use crate::backend::Stored;
use crate::logic;

const ZONES_IN: &str = "/usr/share/zoneinfo";
/// One line for a country's zone, so that the first is the one a person would name (Stockholm, not Berlin).
const ZONE_TABLE: &str = "/usr/share/zoneinfo/zone.tab";
const COUNTRY_TABLE: &str = "/usr/share/zoneinfo/iso3166.tab";

/// A card of the row: its size, its corner, and the middle and size of its face.
const CARD: (i32, i32) = (146, 92);
const CORNER: f64 = 12.0;
const FACE: (f64, f64, i32) = (28.0, 30.0, 32);
const CARDS: usize = 4;

/// What their time remembers from one drawing to the next.
#[derive(Default)]
pub(super) struct State;

/// A person's time of day.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TheirTime {
    /// The city: the address's, else the zone's.
    pub place: String,
    /// "02:20".
    pub clock: String,
    /// From 18:00 to 06:00.
    pub night: bool,
    /// How far the sun (by day) or the moon (by night) is over its arc, from 0 where it rises to 1 where it sets.
    pub arc: f64,
    /// How many minutes their clock is ahead of yours; less than 0 when it is behind.
    pub ahead: i32,
    /// "Same time as you", "8 h behind you".
    pub compared: String,
}

/// Their time at `now`; none where there is nothing to go on.
pub(super) fn of(contact: &Contact, now: DateTime<Utc>) -> Option<TheirTime> {
    // Yours is the offset of the clock the app goes by.
    let mine = logic::now().offset().local_minus_utc() / 60;
    ZONES.with(|zones| at(contact, now, mine, zones))
}

fn at(contact: &Contact, now: DateTime<Utc>, mine: i32, zones: &Zones) -> Option<TheirTime> {
    let (zone, place) = whereabouts(contact, zones, |zone| offset(zone, now))?;
    let theirs = offset(&zone, now)?;
    let there = now + TimeDelta::minutes(theirs.into());
    let minute = there.hour() * 60 + there.minute();
    let night = !(6 * 60..18 * 60).contains(&minute);
    let rises = if night { 18 * 60 } else { 6 * 60 };
    Some(TheirTime {
        place,
        clock: there.format("%H:%M").to_string(),
        night,
        arc: f64::from((minute + 24 * 60 - rises) % (24 * 60)) / f64::from(12 * 60),
        ahead: theirs - mine,
        compared: compared(theirs - mine),
    })
}

/// A zone's offset from UTC at `now`, in minutes; none for a zone this computer doesn't have.
fn offset(zone: &str, now: DateTime<Utc>) -> Option<i32> {
    // `TimeZone::new` answers a name it doesn't know with UTC.
    if !Path::new(ZONES_IN).join(zone).is_file() {
        return None;
    }
    let zone = glib::TimeZone::new(Some(zone));
    let then = glib::DateTime::from_unix_utc(now.timestamp()).ok()?;
    let there = then.to_timezone(&zone).ok()?;
    i32::try_from(there.utc_offset().as_seconds() / 60).ok()
}

fn compared(ahead: i32) -> String {
    let (hours, minutes) = (ahead.abs() / 60, ahead.abs() % 60);
    let by = match (hours, minutes) {
        (0, 0) => return "Same time as you".into(),
        (0, _) => format!("{minutes} min"),
        (_, 0) => format!("{hours} h"),
        _ => format!("{hours} h {minutes} min"),
    };
    let side = if ahead < 0 { "behind" } else { "ahead of" };
    format!("{by} {side} you")
}

/// The system's lists of countries and their zones.
#[derive(Default)]
struct Zones {
    /// A country's code and one of its zones, as `zone.tab` has them.
    zones: Vec<(String, String)>,
    /// A country's name in small letters, and its code.
    countries: Vec<(String, String)>,
}

thread_local! {
    static ZONES: Zones = Zones::parse(
        &std::fs::read_to_string(ZONE_TABLE).unwrap_or_default(),
        &std::fs::read_to_string(COUNTRY_TABLE).unwrap_or_default(),
    );
}

/// Names people write that `iso3166.tab` has otherwise.
const ALSO_CALLED: [(&str, &str); 17] = [
    ("uk", "GB"),
    ("united kingdom", "GB"),
    ("great britain", "GB"),
    ("britain", "GB"),
    ("england", "GB"),
    ("scotland", "GB"),
    ("wales", "GB"),
    ("northern ireland", "GB"),
    ("usa", "US"),
    ("united states of america", "US"),
    ("korea", "KR"),
    ("south korea", "KR"),
    ("holland", "NL"),
    ("czechia", "CZ"),
    ("viet nam", "VN"),
    ("the philippines", "PH"),
    ("uae", "AE"),
];

impl Zones {
    fn parse(zone_table: &str, country_table: &str) -> Self {
        let rows = |table: &str| -> Vec<Vec<String>> {
            table
                .lines()
                .filter(|line| !line.starts_with('#'))
                .map(|line| line.split('\t').map(str::to_owned).collect())
                .collect()
        };
        Self {
            zones: rows(zone_table)
                .into_iter()
                .filter_map(|row| Some((row.first()?.clone(), row.get(2)?.clone())))
                .collect(),
            countries: rows(country_table)
                .into_iter()
                .filter_map(|row| Some((row.get(1)?.to_lowercase(), row.first()?.clone())))
                .collect(),
        }
    }

    /// The code of the country an address names; none for a name not known.
    fn code_of(&self, written: &str) -> Option<&str> {
        let written = written.replace('.', "").trim().to_lowercase();
        let named = |name: &str| name == written;
        ALSO_CALLED
            .iter()
            .find(|(name, _)| named(name))
            .map(|(_, code)| *code)
            .or_else(|| {
                let found = self
                    .countries
                    .iter()
                    .find(|(name, code)| named(name) || code.eq_ignore_ascii_case(&written));
                found.map(|(_, code)| code.as_str())
            })
    }

    /// The zones of `countries`, the first country's first.
    fn of<'a>(&'a self, countries: &'a [&str]) -> impl Iterator<Item = &'a str> {
        countries.iter().flat_map(move |country| {
            let theirs = self.zones.iter().filter(move |(code, _)| code == country);
            theirs.map(|(_, zone)| zone.as_str())
        })
    }
}

/// The city a zone is named after: "America/New_York" is "New York".
fn city_of(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

/// The zone a person is in, and the city to call it: their address first, then their numbers' country codes.
fn whereabouts(
    contact: &Contact,
    zones: &Zones,
    offset: impl Fn(&str) -> Option<i32>,
) -> Option<(String, String)> {
    let address = contact.address.as_ref();
    let city = address.map_or("", |address| address.city.trim());
    let country = address.map_or("", |address| address.country.trim());
    let named: Vec<&str> = if country.is_empty() {
        let numbers = contact.phones.iter().filter_map(|number| dialled(number));
        numbers.flat_map(str::split_whitespace).collect()
    } else {
        vec![zones.code_of(country)?]
    };
    let is_city = |zone: &str| city_of(zone).to_lowercase() == city.to_lowercase();
    let anywhere = || {
        let mut all = zones.zones.iter().map(|(_, zone)| zone.as_str());
        all.find(|zone| !city.is_empty() && is_city(zone))
    };
    let zone = if named.is_empty() {
        anywhere()?
    } else if let Some(zone) = zones.of(&named).find(|zone| is_city(zone)) {
        zone
    } else if country.is_empty() && anywhere().is_some() {
        // The city is one of another country's than the number: which of them is wrong can't be told.
        return None;
    } else {
        // Every clock those countries have has to read the same.
        let mut theirs = zones.of(&named);
        let first = theirs.next()?;
        let reads = offset(first)?;
        if !theirs.all(|zone| offset(zone) == Some(reads)) {
            return None;
        }
        first
    };
    let place = if city.is_empty() {
        city_of(zone)
    } else {
        city.to_owned()
    };
    Some((zone.to_owned(), place))
}

/// Calling codes and the countries each one reaches.
const CODES: &[(&str, &str)] = &[
    (
        "1",
        "US CA AG AI AS BB BM BS DM DO GD GU JM KN KY LC MP MS PR SX TC TT VC VG VI",
    ),
    ("7", "RU KZ"),
    ("20", "EG"),
    ("27", "ZA"),
    ("30", "GR"),
    ("31", "NL"),
    ("32", "BE"),
    ("33", "FR"),
    ("34", "ES"),
    ("36", "HU"),
    ("39", "IT VA"),
    ("40", "RO"),
    ("41", "CH"),
    ("43", "AT"),
    ("44", "GB GG IM JE"),
    ("45", "DK"),
    ("46", "SE"),
    ("47", "NO SJ"),
    ("48", "PL"),
    ("49", "DE"),
    ("51", "PE"),
    ("52", "MX"),
    ("53", "CU"),
    ("54", "AR"),
    ("55", "BR"),
    ("56", "CL"),
    ("57", "CO"),
    ("58", "VE"),
    ("60", "MY"),
    ("61", "AU CC CX"),
    ("62", "ID"),
    ("63", "PH"),
    ("64", "NZ"),
    ("65", "SG"),
    ("66", "TH"),
    ("81", "JP"),
    ("82", "KR"),
    ("84", "VN"),
    ("86", "CN"),
    ("90", "TR"),
    ("91", "IN"),
    ("92", "PK"),
    ("93", "AF"),
    ("94", "LK"),
    ("95", "MM"),
    ("98", "IR"),
    ("211", "SS"),
    ("212", "MA EH"),
    ("213", "DZ"),
    ("216", "TN"),
    ("218", "LY"),
    ("220", "GM"),
    ("221", "SN"),
    ("222", "MR"),
    ("223", "ML"),
    ("224", "GN"),
    ("225", "CI"),
    ("226", "BF"),
    ("227", "NE"),
    ("228", "TG"),
    ("229", "BJ"),
    ("230", "MU"),
    ("231", "LR"),
    ("232", "SL"),
    ("233", "GH"),
    ("234", "NG"),
    ("235", "TD"),
    ("236", "CF"),
    ("237", "CM"),
    ("238", "CV"),
    ("239", "ST"),
    ("240", "GQ"),
    ("241", "GA"),
    ("242", "CG"),
    ("243", "CD"),
    ("244", "AO"),
    ("245", "GW"),
    ("248", "SC"),
    ("249", "SD"),
    ("250", "RW"),
    ("251", "ET"),
    ("252", "SO"),
    ("253", "DJ"),
    ("254", "KE"),
    ("255", "TZ"),
    ("256", "UG"),
    ("257", "BI"),
    ("258", "MZ"),
    ("260", "ZM"),
    ("261", "MG"),
    ("262", "RE YT"),
    ("263", "ZW"),
    ("264", "NA"),
    ("265", "MW"),
    ("266", "LS"),
    ("267", "BW"),
    ("268", "SZ"),
    ("269", "KM"),
    ("290", "SH"),
    ("291", "ER"),
    ("297", "AW"),
    ("298", "FO"),
    ("299", "GL"),
    ("350", "GI"),
    ("351", "PT"),
    ("352", "LU"),
    ("353", "IE"),
    ("354", "IS"),
    ("355", "AL"),
    ("356", "MT"),
    ("357", "CY"),
    ("358", "FI AX"),
    ("359", "BG"),
    ("370", "LT"),
    ("371", "LV"),
    ("372", "EE"),
    ("373", "MD"),
    ("374", "AM"),
    ("375", "BY"),
    ("376", "AD"),
    ("377", "MC"),
    ("378", "SM"),
    ("380", "UA"),
    ("381", "RS"),
    ("382", "ME"),
    ("385", "HR"),
    ("386", "SI"),
    ("387", "BA"),
    ("389", "MK"),
    ("420", "CZ"),
    ("421", "SK"),
    ("423", "LI"),
    ("500", "FK"),
    ("501", "BZ"),
    ("502", "GT"),
    ("503", "SV"),
    ("504", "HN"),
    ("505", "NI"),
    ("506", "CR"),
    ("507", "PA"),
    ("508", "PM"),
    ("509", "HT"),
    ("590", "GP BL MF"),
    ("591", "BO"),
    ("592", "GY"),
    ("593", "EC"),
    ("594", "GF"),
    ("595", "PY"),
    ("596", "MQ"),
    ("597", "SR"),
    ("598", "UY"),
    ("599", "CW BQ"),
    ("670", "TL"),
    ("672", "NF"),
    ("673", "BN"),
    ("674", "NR"),
    ("675", "PG"),
    ("676", "TO"),
    ("677", "SB"),
    ("678", "VU"),
    ("679", "FJ"),
    ("680", "PW"),
    ("681", "WF"),
    ("682", "CK"),
    ("683", "NU"),
    ("685", "WS"),
    ("686", "KI"),
    ("687", "NC"),
    ("688", "TV"),
    ("689", "PF"),
    ("690", "TK"),
    ("691", "FM"),
    ("692", "MH"),
    ("850", "KP"),
    ("852", "HK"),
    ("853", "MO"),
    ("855", "KH"),
    ("856", "LA"),
    ("880", "BD"),
    ("886", "TW"),
    ("960", "MV"),
    ("961", "LB"),
    ("962", "JO"),
    ("963", "SY"),
    ("964", "IQ"),
    ("965", "KW"),
    ("966", "SA"),
    ("967", "YE"),
    ("968", "OM"),
    ("970", "PS"),
    ("971", "AE"),
    ("972", "IL"),
    ("973", "BH"),
    ("974", "QA"),
    ("975", "BT"),
    ("976", "MN"),
    ("977", "NP"),
    ("992", "TJ"),
    ("993", "TM"),
    ("994", "AZ"),
    ("995", "GE"),
    ("996", "KG"),
    ("998", "UZ"),
];

/// The countries a number reaches, if it says: one written with `+` or `00` and a calling code.
fn dialled(number: &str) -> Option<&'static str> {
    let number = number.trim().trim_start_matches("tel:").trim_start();
    let rest = number
        .strip_prefix('+')
        .or_else(|| number.strip_prefix("00"))?;
    let digits: String = rest
        .chars()
        .filter(|sign| !matches!(sign, ' ' | '-' | '.' | '(' | ')'))
        .take_while(char::is_ascii_digit)
        .take(3)
        .collect();
    // No calling code is the start of another.
    (1..=digits.len()).find_map(|length| {
        let code = CODES.iter().find(|(code, _)| *code == &digits[..length]);
        code.map(|(_, countries)| *countries)
    })
}

/// Which of the people, by how far ahead of you each is, the row shows: up to four whose clock differs from yours, one
/// for each clock before a second on the same one, in the order they came.
fn pick(ahead: &[i32]) -> Vec<usize> {
    let away = || (0..ahead.len()).filter(|&at| ahead[at] != 0);
    let mut picked: Vec<usize> = Vec::new();
    for at in away() {
        if picked.len() < CARDS && picked.iter().all(|&other| ahead[other] != ahead[at]) {
            picked.push(at);
        }
    }
    for at in away() {
        if picked.len() < CARDS && !picked.contains(&at) {
            picked.push(at);
        }
    }
    picked.sort_unstable();
    picked
}

/// The row of cards showing the time where `people` are; none when nobody's clock is known to differ from yours.
pub(super) fn row(me: &Rc<Contacts>, people: &[Stored]) -> Option<gtk::Widget> {
    let now = logic::now().with_timezone(&Utc);
    let known: Vec<(&Stored, TheirTime)> = people
        .iter()
        .filter_map(|stored| Some((stored, of(&stored.contact, now)?)))
        .collect();
    let ahead: Vec<i32> = known.iter().map(|(_, time)| time.ahead).collect();
    let picked = pick(&ahead);
    if picked.is_empty() {
        return None;
    }

    let row = gtk::Box::new(gtk::Orientation::Vertical, 8);
    row.add_css_class("their-time");
    let heading = gtk::Label::new(Some("Their time now"));
    heading.add_css_class("their-heading");
    heading.set_accessible_role(gtk::AccessibleRole::Heading);
    heading.set_xalign(0.0);
    // Four side by side, two over two in a narrow window.
    let cards = gtk::FlowBox::new();
    cards.set_selection_mode(gtk::SelectionMode::None);
    cards.set_homogeneous(true);
    cards.set_min_children_per_line(2);
    cards.set_max_children_per_line(CARDS as u32);
    cards.set_column_spacing(12);
    cards.set_row_spacing(12);
    cards.set_halign(gtk::Align::Start);

    let shown: Vec<Card> = picked
        .into_iter()
        .map(|at| {
            let (stored, time) = &known[at];
            let card = Card::new(Rc::downgrade(me), stored, time);
            cards.append(&card.button);
            // The card is what the keyboard reaches, not the box around it.
            if let Some(slot) = card.button.parent() {
                slot.set_focusable(false);
            }
            card
        })
        .collect();
    row.append(&heading);
    row.append(&cards);
    keep_time(&row, Rc::new(shown));
    Some(row.upcast())
}

/// Until the minute turns.
fn until_next_minute(second: u32) -> Duration {
    Duration::from_secs(u64::from(60 - second.min(59)))
}

/// Reads the clocks again as each minute turns, only while the row is on screen.
fn keep_time(row: &gtk::Box, cards: Rc<Vec<Card>>) {
    let ticking: Rc<RefCell<Option<glib::JoinHandle<()>>>> = Rc::default();
    let stop = ticking.clone();
    row.connect_map(move |_| {
        let cards = cards.clone();
        let tick = glib::spawn_future_local(async move {
            loop {
                let now = logic::now().with_timezone(&Utc);
                cards.iter().for_each(|card| card.read(now));
                glib::timeout_future(until_next_minute(now.second())).await;
            }
        });
        if let Some(before) = ticking.replace(Some(tick)) {
            before.abort();
        }
    });
    row.connect_unmap(move |_| {
        if let Some(tick) = stop.take() {
            tick.abort();
        }
    });
}

/// One person's card: their face and time on the sky of their hour.
struct Card {
    button: gtk::Button,
    contact: Contact,
    name: String,
    words: Words,
}

/// What on a card changes with its hour.
#[derive(Clone)]
struct Words {
    sky: gtk::DrawingArea,
    night: Rc<Cell<bool>>,
    clock: gtk::Label,
    place: gtk::Label,
    called: gtk::Label,
}

impl Words {
    /// Colours the words for the card's own light, which is not always the window's, and draws its sky again.
    fn ink(&self) {
        let palette = lit(self.night.get());
        colour(&self.clock, &palette.text);
        colour(&self.called, &palette.text);
        colour(&self.place, &palette.text2);
        self.sky.queue_draw();
    }
}

impl Card {
    fn new(me: Weak<Contacts>, stored: &Stored, time: &TheirTime) -> Self {
        let name = logic::title(&stored.contact);
        let night = Rc::new(Cell::new(time.night));
        let sky = gtk::DrawingArea::new();
        sky.set_content_width(CARD.0);
        sky.set_content_height(CARD.1);
        let dark = night.clone();
        sky.set_draw_func(move |_, cr, width, height| {
            paint(cr, width.into(), height.into(), dark.get())
        });

        let on = gtk::Fixed::new();
        let (x, y, size) = FACE;
        let half = f64::from(size) / 2.0;
        on.put(&face(&stored.contact, size), x - half, y - half);
        let text = |words: &str, class: &str, width: i32| {
            let label = gtk::Label::new(Some(words));
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_size_request(width, -1);
            label.set_max_width_chars(1);
            label
        };
        let clock = text(&time.clock, "their-clock", CARD.0 - 60);
        let place = text(&time.place, "their-place", CARD.0 - 60);
        let called = text(&name, "their-name", CARD.0 - 24);
        on.put(&clock, 52.0, 12.0);
        on.put(&place, 52.0, 33.0);
        on.put(&called, 12.0, 64.0);

        let card = gtk::Overlay::new();
        card.set_child(Some(&sky));
        card.add_overlay(&on);
        let button = gtk::Button::new();
        button.add_css_class("their-card");
        button.set_child(Some(&card));
        button.set_halign(gtk::Align::Start);
        let url = stored.url.clone();
        button.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.open(&url);
            }
        });

        let words = Words {
            sky,
            night,
            clock,
            place,
            called,
        };
        words.ink();
        let again = words.clone();
        theme::on_fade(&button, move || again.ink());

        let card = Self {
            button,
            contact: stored.contact.clone(),
            name,
            words,
        };
        card.say(time);
        card
    }

    /// The card's time at `now`.
    fn read(&self, now: DateTime<Utc>) {
        let Some(time) = of(&self.contact, now) else {
            return;
        };
        if self.words.night.replace(time.night) != time.night {
            self.words.ink();
        }
        self.words.clock.set_text(&time.clock);
        self.say(&time);
    }

    /// The card in words, for a screen reader.
    fn say(&self, time: &TheirTime) {
        let light = if time.night { "night" } else { "day" };
        let words = format!(
            "{}, {} in {}, {}, {light}",
            self.name, time.clock, time.place, time.compared
        );
        self.button
            .update_property(&[gtk::accessible::Property::Label(&words)]);
    }
}

/// The colours a card is drawn in: the dark ones at its night, else the window's own.
pub(super) fn lit(night: bool) -> Palette {
    let look = theme::look();
    if !night || look.dark {
        return look.palette.clone();
    }
    let mut dark = look.theme.clone();
    dark.theme = Mode::Dark;
    dark.palette()
}

pub(super) fn colour(label: &gtk::Label, token: &str) {
    let Ok(rgba) = gdk::RGBA::parse(token) else {
        return;
    };
    let part = |value: f32| (value.clamp(0.0, 1.0) * 65535.0) as u16;
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrColor::new_foreground(
        part(rgba.red()),
        part(rgba.green()),
        part(rgba.blue()),
    ));
    attributes.insert(pango::AttrInt::new_foreground_alpha(
        part(rgba.alpha()).max(1),
    ));
    label.set_attributes(Some(&attributes));
}

/// The sky of a card: the look's own scene by day or by night under its veil, within its rounded edge.
pub(super) fn sky(cr: &gtk::cairo::Context, width: f64, height: f64, night: bool) {
    let look = theme::look();
    let palette = lit(night);
    let scene = match look.theme.design {
        Design::Linen => "linen",
        Design::Frost => "frost",
    };
    let scene = wallpaper::scene_for(scene, night).unwrap_or(&wallpaper::SCENES[0]);
    outline(cr, 0.0, width, height);
    cr.save().ok();
    cr.clip_preserve();
    wallpaper::draw(cr, scene, width, height);
    kit::source(cr, &palette.veil);
    cr.paint().ok();
    // Daylight in the dark theme is dimmed.
    if look.dark && !night {
        cr.paint_with_alpha(0.5).ok();
    }
    cr.restore().ok();
    outline(cr, 0.5, width, height);
    kit::source(cr, &palette.border);
    cr.set_line_width(1.0);
    cr.stroke().ok();
}

/// A card of the row: its sky, with a ring behind the face.
fn paint(cr: &gtk::cairo::Context, width: f64, height: f64, night: bool) {
    sky(cr, width, height, night);
    cr.new_path();
    let (x, y, size) = FACE;
    let ring = lit(night).bubble_line;
    kit::disc(cr, x, y, f64::from(size) / 2.0 + 2.0, &ring);
}

/// A card's rounded edge, `inset` from its sides.
fn outline(cr: &gtk::cairo::Context, inset: f64, width: f64, height: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};

    let radius = CORNER - inset;
    let (left, top) = (inset + radius, inset + radius);
    let (right, bottom) = (width - inset - radius, height - inset - radius);
    cr.new_path();
    cr.arc(right, top, radius, -FRAC_PI_2, 0.0);
    cr.arc(right, bottom, radius, 0.0, FRAC_PI_2);
    cr.arc(left, bottom, radius, FRAC_PI_2, PI);
    cr.arc(left, top, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use autark_pim::vcard::Address;

    use super::*;

    fn system() -> Zones {
        Zones::parse(
            &std::fs::read_to_string(ZONE_TABLE).unwrap(),
            &std::fs::read_to_string(COUNTRY_TABLE).unwrap(),
        )
    }

    fn person(phones: &[&str], city: &str, country: &str) -> Contact {
        let address = Address {
            city: city.into(),
            country: country.into(),
            ..Default::default()
        };
        Contact {
            phones: phones.iter().map(|phone| (*phone).to_owned()).collect(),
            address: (!address.is_empty()).then_some(address),
            ..Default::default()
        }
    }

    fn utc(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time).unwrap().into()
    }

    /// The clock the boards are drawn at, and yours: Iligan.
    const BOARD: &str = "2026-12-28T10:20:00+08:00";
    const ILIGAN: i32 = 8 * 60;

    fn then(contact: &Contact, when: &str) -> Option<TheirTime> {
        at(contact, utc(when), ILIGAN, &system())
    }

    fn said(contact: &Contact) -> Option<(String, String, String)> {
        then(contact, BOARD).map(|time| (time.clock, time.place, time.compared))
    }

    fn says(clock: &str, place: &str, compared: &str) -> Option<(String, String, String)> {
        Some((clock.into(), place.into(), compared.into()))
    }

    #[test]
    fn a_number_says_the_country_and_a_country_of_one_clock_says_the_time() {
        for (number, clock, city, compared) in [
            ("+81 3 0000 0041", "11:20", "Tokyo", "1 h ahead of you"),
            ("+46 8 000 00 52", "03:20", "Stockholm", "7 h behind you"),
            ("+44 20 7946 0184", "02:20", "London", "8 h behind you"),
            ("0044 7700 900184", "02:20", "London", "8 h behind you"),
            ("+63 900 000 0145", "10:20", "Manila", "Same time as you"),
            ("+234 1 000 0226", "03:20", "Lagos", "7 h behind you"),
            ("+49 (30) 000-000", "03:20", "Berlin", "7 h behind you"),
        ] {
            let found = said(&person(&[number], "", ""));
            assert_eq!(found, says(clock, city, compared), "{number}");
        }
    }

    #[test]
    fn nothing_to_go_on_and_several_clocks_say_no_time() {
        for contact in [
            person(&[], "", ""),
            person(&["0900 000 0145"], "", ""),
            person(&["+1 212 555 0163"], "", ""),
            person(&["+61 2 0000 0000"], "", ""),
            person(&["+44 20 7946 0184", "+63 900 000 0145"], "", ""),
            person(&["+999 1"], "", ""),
            person(&[], "Nowhere", ""),
            person(&[], "London", "Canada"),
            person(&["+63 900 000 0145"], "London", ""),
            person(&["+63 900 000 0145"], "", "Atlantis"),
        ] {
            assert_eq!(said(&contact), None, "{contact:?}");
        }
    }

    #[test]
    fn a_city_says_which_of_several_clocks() {
        for (contact, clock, city) in [
            (
                person(&["+1 212 555 0163"], "New York", ""),
                "21:20",
                "New York",
            ),
            (person(&[], "new york", "U.S.A."), "21:20", "new york"),
            (
                person(&["+63 900 000 0145"], "Iligan", ""),
                "10:20",
                "Iligan",
            ),
            (person(&[], "London", ""), "02:20", "London"),
            (person(&[], "Cambridge", "UK"), "02:20", "Cambridge"),
            (
                person(&["+63 900 000 0145"], "Leeds", "GB"),
                "02:20",
                "Leeds",
            ),
        ] {
            let found = then(&contact, BOARD).map(|time| (time.clock, time.place));
            assert_eq!(found, Some((clock.into(), city.into())), "{contact:?}");
        }
        assert_eq!(said(&person(&[], "Boston", "United States")), None);
    }

    #[test]
    fn summer_time_and_half_hours_are_the_zone_lists() {
        let london = person(&["+44 20 7946 0184"], "", "");
        let summer = then(&london, "2026-07-01T10:20:00+08:00").unwrap();
        assert_eq!(
            (summer.clock.as_str(), summer.compared.as_str()),
            ("03:20", "7 h behind you")
        );
        let india = said(&person(&["+91 11 0000 0000"], "", ""));
        assert_eq!(india.unwrap().2, "2 h 30 min behind you");
        let nepal = said(&person(&["+977 1 000000"], "", ""));
        assert_eq!(nepal.unwrap().2, "2 h 15 min behind you");
    }

    #[test]
    fn night_is_from_six_to_six_and_the_arc_runs_from_one_to_the_next() {
        let manila = person(&["+63 900 000 0145"], "", "");
        for (time, night, arc) in [
            ("06:00", false, 0.0),
            ("12:00", false, 0.5),
            ("17:59", false, 719.0 / 720.0),
            ("18:00", true, 0.0),
            ("00:00", true, 0.5),
            ("05:59", true, 719.0 / 720.0),
        ] {
            let found = then(&manila, &format!("2026-12-28T{time}:00+08:00")).unwrap();
            assert_eq!((found.night, found.arc), (night, arc), "{time}");
        }
    }

    #[test]
    fn the_row_takes_one_of_each_clock_first() {
        // Arai, Berg, Castillo, Delgado, Ellis, Okoro: Tokyo, Stockholm, here, New York, London, Lagos.
        assert_eq!(pick(&[60, -420, 0, -780, -480, -420]), [0, 1, 3, 4]);
        assert_eq!(pick(&[-420, -420, 0, -420]), [0, 1, 3]);
        assert!(pick(&[0, 0]).is_empty());
    }

    #[test]
    fn the_clocks_are_read_as_the_minute_turns() {
        assert_eq!(until_next_minute(0), Duration::from_secs(60));
        assert_eq!(until_next_minute(45), Duration::from_secs(15));
        assert_eq!(until_next_minute(59), Duration::from_secs(1));
    }
}

//! The gallery: every widget as a small card, in two halves, with the ones on the desktop faded and ticked.

use autark_common::desk::Rect;
use autark_manor::model::{Snapshot, State};
use gtk::prelude::*;

use super::super::grid::{Place, Size};
use super::super::settings::Settings;
use super::super::{Sources, frame};
use super::{Editor, Group, Target};

/// A widget as the gallery knows it.
struct Entry {
    kind: &'static str,
    name: &'static str,
    /// Its sign, and the system colour of the tile under it.
    icon: &'static str,
    tint: &'static str,
    /// What a made-up preview says: its header, a large figure, and lines.
    sample: (&'static str, &'static str, &'static [&'static str]),
}

const fn entry(
    kind: &'static str,
    name: &'static str,
    icon: &'static str,
    tint: &'static str,
    sample: (&'static str, &'static str, &'static [&'static str]),
) -> Entry {
    Entry {
        kind,
        name,
        icon,
        tint,
        sample,
    }
}

const LAPTOP: [Entry; 5] = [
    entry(
        "clock",
        "Clock and calendar",
        "alarm-clock",
        "sys_indigo",
        ("Monday", "16:20", &["28 December"]),
    ),
    entry(
        "weather",
        "Weather",
        "sun",
        "sys_blue",
        ("Weather", "29°", &["Partly cloudy", "H 31°  L 24°"]),
    ),
    entry(
        "battery",
        "Battery",
        "zap",
        "sys_green",
        ("Battery", "80%", &["This laptop"]),
    ),
    entry(
        "resources",
        "Resources",
        "activity",
        "sys_blue",
        ("Resources", "23%", &["CPU"]),
    ),
    entry(
        "note",
        "Pinned note",
        "pencil",
        "sys_yellow",
        (
            "Pinned note",
            "",
            &["2 of 8 done", "A thing to do", "Another thing to do"],
        ),
    ),
];

const MANOR: [Entry; 6] = [
    entry(
        "manor-coming-up",
        "Coming up",
        "calendar-days",
        "sys_red",
        ("Coming up", "17:30", &["Your next event", "in 1 h 10 min"]),
    ),
    entry(
        "manor-chores",
        "Chores",
        "list-checks",
        "sys_purple",
        (
            "Chores",
            "3",
            &["2 of 5 done", "The next chore", "and 2 more"],
        ),
    ),
    entry(
        "manor-fridge",
        "Fridge",
        "refrigerator",
        "sys_cyan",
        ("Fridge", "", &["Running", "1.1 kWh a day", "No dates yet"]),
    ),
    entry(
        "manor-fridge-power",
        "Fridge power",
        "zap",
        "sys_indigo",
        ("Fridge power", "90 W", &["peak 180 W at 07:00"]),
    ),
    entry(
        "manor-meal",
        "Tonight’s meal",
        "utensils",
        "sys_orange",
        ("Tonight’s meal", "", &["The dish for tonight", "Monday"]),
    ),
    entry(
        "manor-groceries",
        "Groceries",
        "shopping-basket",
        "sys_green",
        ("Groceries", "6", &["to buy", "The first on the list"]),
    ),
];

/// What the widget of `kind` is called.
pub(super) fn name(kind: &str) -> &'static str {
    let mut all = LAPTOP.iter().chain(&MANOR);
    all.find(|entry| entry.kind == kind)
        .map_or("Widget", |entry| entry.name)
}

pub(super) fn group_of(kind: &str) -> Group {
    if MANOR.iter().any(|entry| entry.kind == kind) {
        Group::Manor
    } else {
        Group::Laptop
    }
}

/// Whether the manor has something current enough to show on a card.
pub(super) fn readable(snapshot: Option<&Snapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        matches!(snapshot.state, State::Ok | State::Stale | State::Waiting)
            && snapshot.summary.is_some()
    })
}

/// Whether the preview of `kind` is its own card. This laptop's figures are read for the gallery. The rest show only
/// what is read anyway: a preview never has the place sent, the wall read or the note shown.
fn live(kind: &str, settings: &Settings, has_location: bool, manor_readable: bool) -> bool {
    match kind {
        "clock" | "battery" | "resources" => true,
        "weather" => settings.on_desktop(kind) && settings.weather && has_location,
        "note" => settings.on_desktop(kind),
        // Its own card would say why the manor can't be reached, which only a card on the desktop says.
        _ => settings.on_desktop(kind) && manor_readable,
    }
}

/// The card of `entry`'s widget as the gallery shows it: its own, or a made-up one.
fn shown(entry: &Entry, sources: &Sources, settings: &Settings) -> gtk::Widget {
    let readable = sources.manor.with(|snapshot| readable(snapshot.as_ref()));
    let card = if live(entry.kind, settings, sources.location.is_some(), readable) {
        let place = Place {
            kind: entry.kind.to_owned(),
            size: Size::Small,
            column: 0,
            row: 0,
        };
        sources.card(&place)
    } else {
        None
    };
    card.unwrap_or_else(|| sample(entry))
}

/// The preview of `kind`, to be dragged out.
pub(super) fn preview(sources: &Sources, settings: &Settings, kind: &str) -> Option<gtk::Widget> {
    let mut all = LAPTOP.iter().chain(&MANOR);
    all.find(|entry| entry.kind == kind)
        .map(|entry| shown(entry, sources, settings))
}

/// A preview as a screen reader is told of it.
fn item_name(name: &str, placed: bool) -> String {
    if placed {
        format!("{name}, already out")
    } else {
        name.to_owned()
    }
}

/// The button that steps the gallery down, or brings it back.
pub(super) fn lower_says(button: &gtk::Button, down: bool) {
    let (word, said) = if down {
        ("Show", "Show the gallery")
    } else {
        ("Hide", "Hide the gallery")
    };
    button.set_label(word);
    button.update_property(&[gtk::accessible::Property::Label(said)]);
}

/// What stands under the gallery's title, in a gallery `width` wide.
fn under_title(refused: Option<&'static str>, unsaved: bool, width: i32) -> Option<&'static str> {
    if refused.is_some() {
        return refused;
    }
    if unsaved {
        return Some("Changes can’t be saved.");
    }
    // No room for it on a narrow screen.
    (width > 1000).then_some("Drag one onto the desktop, or press it.")
}

/// The gallery, laid out at `at` on the screen, and what of it can have the keyboard.
pub(super) fn build(
    editor: &Editor,
    sources: &Sources,
    settings: &Settings,
    drawn: &[Place],
    account: bool,
    at: Rect,
) -> (gtk::Overlay, Vec<(Target, gtk::Widget)>) {
    let mut targets = Vec::new();
    // With no Manor there is one half, and nothing to choose.
    let group = if account {
        editor.group.get()
    } else {
        Group::Laptop
    };

    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    words.append(&said("Edit widgets", "edit-title"));
    if let Some(under) = under_title(editor.refused.get(), sources.unsaved.get(), at.width) {
        words.append(&said(under, "edit-how"));
    }
    let header = gtk::CenterBox::new();
    header.add_css_class("edit-header");
    header.set_start_widget(Some(&words));
    if account {
        let choice = gtk::Box::builder()
            .homogeneous(true)
            .width_request(220)
            .valign(gtk::Align::Center)
            .build();
        choice.add_css_class("edit-choice");
        for (half, label) in [(Group::Laptop, "This laptop"), (Group::Manor, "Manor")] {
            let button = gtk::ToggleButton::builder()
                .label(label)
                .active(half == group)
                .build();
            let me = editor.me.clone();
            button.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.show_group(half);
                }
            });
            choice.append(&button);
            targets.push((Target::Group(half), button.upcast()));
        }
        header.set_center_widget(Some(&choice));
    }
    let done = gtk::Button::builder()
        .label("Done")
        .valign(gtk::Align::Center)
        .build();
    done.add_css_class("edit-done");
    let me = editor.me.clone();
    done.connect_clicked(move |_| {
        if let Some(me) = me.upgrade() {
            me.close();
        }
    });
    let lower = gtk::Button::builder()
        .valign(gtk::Align::Center)
        // The keyboard stays where it is for a click: on the widget picked, the gallery would not come back.
        .focus_on_click(false)
        .build();
    lower.add_css_class("edit-lower");
    lower_says(&lower, false);
    let me = editor.me.clone();
    lower.connect_clicked(move |_| {
        if let Some(me) = me.upgrade() {
            me.toggle_gallery();
        }
    });
    let end = gtk::Box::builder().spacing(8).build();
    end.append(&lower);
    end.append(&done);
    header.set_end_widget(Some(&end));

    let items = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    // A focused preview's ring has room inside what scrolls.
    items.add_css_class("edit-items");
    if !account {
        items.set_halign(gtk::Align::Center);
    }
    let entries: &[Entry] = match group {
        Group::Laptop => &LAPTOP,
        Group::Manor => &MANOR,
    };
    for entry in entries {
        // What has no room is not out, whatever the file says.
        let placed = drawn.iter().any(|place| place.kind == entry.kind);
        let button = item(entry, &shown(entry, sources, settings), placed);
        let me = editor.me.clone();
        let kind = entry.kind;
        button.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.add(kind);
            }
        });
        items.append(&button);
        targets.push((Target::Item(kind.to_owned()), button.upcast()));
    }
    targets.push((Target::Lower, lower.upcast()));
    targets.push((Target::Done, done.upcast()));

    let scroll = gtk::ScrolledWindow::builder()
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&items)
        .build();
    let sheet = gtk::Box::new(gtk::Orientation::Vertical, 6);
    sheet.add_css_class("edit-gallery");
    sheet.set_size_request(at.width, at.height);
    sheet.append(&header);
    sheet.append(&scroll);
    // The wallpaper's glass under it, which also hides the dock it stands on.
    let both = gtk::Overlay::builder()
        .child(&sources.glass.pane(at))
        .build();
    both.add_overlay(&sheet);
    both.add_css_class("edit-sheet");
    (both, targets)
}

fn said(words: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(words).xalign(0.0).build();
    label.add_css_class(class);
    label
}

/// A widget in the gallery: pressed, it goes to the desktop. One that is there already cannot be pressed.
fn item(entry: &Entry, card: &gtk::Widget, placed: bool) -> gtk::Button {
    let (wide, high) = Size::Small.pixels();
    let slot = frame::slot(card, wide, high);
    slot.set_can_target(false);
    slot.set_can_focus(false);
    let names = gtk::Box::builder()
        .spacing(4)
        .halign(gtk::Align::Center)
        .build();
    if placed {
        names.append(&frame::sign("check", 14));
    }
    names.append(&said(entry.name, "edit-name"));
    let all = gtk::Box::new(gtk::Orientation::Vertical, 6);
    all.append(&slot);
    all.append(&names);
    let button = gtk::Button::builder()
        .child(&all)
        .sensitive(!placed)
        .valign(gtk::Align::Start)
        .build();
    button.add_css_class("edit-item");
    let named = item_name(entry.name, placed);
    button.update_property(&[gtk::accessible::Property::Label(&named)]);
    button
}

/// A made-up Manor card is dressed as the Manor's own are, which is where their signs get their colours (manor.css).
fn dress(kind: &str) -> Option<&'static str> {
    (group_of(kind) == Group::Manor).then_some("manor-card")
}

/// A preview with made-up words, for a widget whose own card would have to read or send something.
fn sample(entry: &Entry) -> gtk::Widget {
    let (title, figure, lines) = entry.sample;
    let frame = frame::frame(Size::Small, entry.icon, entry.tint, title);
    if let Some(class) = dress(entry.kind) {
        frame.card.add_css_class(class);
    }
    if !figure.is_empty() {
        frame.body.append(&said(figure, "edit-figure"));
    }
    for line in lines {
        let label = frame::quiet(line);
        label.set_wrap(false);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        frame.body.append(&label);
    }
    frame.card.upcast()
}

#[cfg(test)]
mod tests {
    use super::super::NO_ROOM;
    use super::*;

    #[test]
    fn a_made_up_manor_card_is_dressed_as_the_manors_are() {
        for entry in &MANOR {
            assert_eq!(dress(entry.kind), Some("manor-card"), "{}", entry.kind);
        }
        for entry in &LAPTOP {
            assert_eq!(dress(entry.kind), None, "{}", entry.kind);
        }
    }

    #[test]
    fn the_header_says_when_choices_are_not_being_saved() {
        let saved = |words: &str| words.contains("saved");
        assert!(under_title(None, true, 1120).is_some_and(saved));
        // On a narrow gallery too, which has no room for the hint.
        assert!(under_title(None, true, 800).is_some_and(saved));
        assert!(under_title(None, false, 1120).is_some_and(|words| words.starts_with("Drag")));
        assert_eq!(under_title(None, false, 800), None);
        // What has just been refused says so before either.
        assert_eq!(under_title(Some(NO_ROOM), true, 800), Some(NO_ROOM));
    }

    #[test]
    fn a_preview_of_a_widget_that_is_out_says_so() {
        assert_eq!(item_name("Battery", true), "Battery, already out");
        assert_eq!(item_name("Battery", false), "Battery");
    }

    /// No real-looking place or note stands where nothing was read.
    #[test]
    fn a_made_up_card_is_headed_by_its_widgets_name() {
        // The clock's is never made up.
        for entry in LAPTOP.iter().skip(1).chain(&MANOR) {
            assert_eq!(entry.sample.0, entry.name, "{}", entry.kind);
        }
    }

    #[test]
    fn a_preview_is_made_up_unless_its_widget_reads_anyway() {
        let on = Settings {
            desktop: true,
            weather: true,
            ..Settings::default()
        };
        let shows = |kind: &str, settings: &Settings| live(kind, settings, true, true);
        // This laptop's own figures leave it nowhere.
        for kind in ["clock", "battery", "resources"] {
            assert!(live(kind, &Settings::default(), false, false), "{kind}");
        }
        for kind in ["weather", "note", "manor-meal"] {
            assert!(shows(kind, &on), "{kind}");
        }
        // Not on the desktop: nothing is sent, read or shown for a preview.
        let mut away = on.clone();
        away.hidden = ["weather", "note", "manor-meal"]
            .map(str::to_owned)
            .to_vec();
        for kind in ["weather", "note", "manor-meal", "manor-fridge"] {
            assert!(!shows(kind, &away), "{kind}");
        }
        // Switched off, or with no place to ask for.
        let mut off = on.clone();
        off.weather = false;
        assert!(!shows("weather", &off));
        assert!(!live("weather", &on, false, true));
        // A card that could only say why the manor can't be reached.
        assert!(!live("manor-meal", &on, true, false));
    }
}

//! Every class of the shared app sheet (`app.css`) in one window, to see the family at a glance and shoot it:
//! `tests/look/shoot.sh gallery light`. A header with a search field and a segmented control, a sidebar with
//! sections, cards of rows, each kind of button, a slider, a switch, a stepper, a popover, a tooltip, an empty state,
//! a media HUD on black, a month of calendar day pills and a card of fields (an entry, a dropdown, a notes field).
//!
//! `--popover` opens the popover once the window is up, `--alert` an alert, `--dropdown` the dropdown's list, so a
//! shot can show them.

use autark_common::app::{self, Header};
use gtk::prelude::*;

const CSS: &str = "
window.gallery {
  font-family: \"Geist\", \"Inter\", sans-serif;
  font-size: 13px;
}

.gallery-pane {
  padding: 20px 24px;
}

.gallery-heading {
  font-size: 13px;
  font-weight: 600;
  color: @heading;
}

.gallery-note {
  font-size: 12px;
  color: @text2;
}

.gallery-picture {
  padding: 16px;
  border-radius: 10px;
  background-image: linear-gradient(135deg, @sys_indigo, @sys_teal);
}
";

fn main() -> gtk::glib::ExitCode {
    let application = gtk::Application::builder()
        .application_id("org.autark.Gallery")
        .flags(
            gtk::gio::ApplicationFlags::NON_UNIQUE
                | gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE,
        )
        .build();
    application.connect_command_line(|application, command_line| {
        let words: Vec<String> = command_line
            .arguments()
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        build(
            application,
            words.iter().any(|word| word == "--popover"),
            words.iter().any(|word| word == "--alert"),
            words.iter().any(|word| word == "--dropdown"),
        );
        gtk::glib::ExitCode::SUCCESS
    });
    application.run()
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(["gallery-heading"])
        .build()
}

fn row(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("app-row");
    let label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    row.append(&label);
    widget.set_valign(gtk::Align::Center);
    row.append(widget);
    row
}

fn button(label: &str, class: Option<&str>) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    if let Some(class) = class {
        button.add_css_class(class);
    }
    button
}

fn sidebar() -> gtk::Box {
    let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
    side.add_css_class("app-sidebar");
    side.set_size_request(220, -1);
    for (title, items) in [
        ("Favourites", &["Home", "Documents", "Downloads"][..]),
        ("Locations", &["Autark", "Trash"][..]),
    ] {
        side.append(&app::section(title));
        let list = gtk::ListBox::new();
        list.add_css_class("app-list");
        for item in items {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&gtk::Image::from_icon_name("folder-symbolic"));
            row.append(&gtk::Label::new(Some(item)));
            list.append(&row);
        }
        if title == "Favourites" {
            list.select_row(list.row_at_index(0).as_ref());
        }
        side.append(&list);
    }
    side
}

fn controls_card() -> gtk::Box {
    let group = gtk::Box::new(gtk::Orientation::Vertical, 0);
    group.add_css_class("app-group");
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_value(62.0);
    scale.set_size_request(200, -1);
    group.append(&row("Brightness", &scale));
    let switch = gtk::Switch::builder().active(true).build();
    group.append(&row("Wi-Fi", &switch));
    let off = gtk::Switch::new();
    group.append(&row("Bluetooth", &off));
    let spin = gtk::SpinButton::with_range(0.0, 60.0, 1.0);
    spin.set_value(25.0);
    group.append(&row("Minutes", &spin));
    let choice = app::segmented(&["Light", "Dark", "Auto"]);
    group.append(&row("Appearance", &choice));
    group
}

fn buttons() -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.append(&button("Default", None));
    line.append(&button("Primary", Some("primary")));
    line.append(&button("Delete", Some("destructive")));
    line.append(&button("Flat", Some("flat")));
    let disabled = button("Disabled", None);
    disabled.set_sensitive(false);
    line.append(&disabled);
    let tip = button("Hover me", None);
    tip.set_tooltip_text(Some("A tooltip on glass"));
    tip.set_widget_name("tooltip-button");
    line.append(&tip);
    line
}

fn menu() -> gtk::MenuButton {
    let model = gtk::gio::Menu::new();
    model.append(Some("Open"), Some("app.none"));
    model.append(Some("Rename…"), Some("app.none"));
    model.append(Some("Move to Trash"), Some("app.none"));
    gtk::MenuButton::builder()
        .label("Menu")
        .menu_model(&model)
        .build()
}

fn popover_button() -> (gtk::MenuButton, gtk::Popover) {
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
    inner.append(&heading("A popover"));
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    scale.set_value(0.4);
    scale.set_size_request(180, -1);
    inner.append(&scale);
    inner.append(&button("Done", Some("primary")));
    let popover = gtk::Popover::builder().child(&inner).build();
    let button = gtk::MenuButton::builder()
        .label("Popover")
        .popover(&popover)
        .build();
    (button, popover)
}

fn empty() -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 0);
    empty.add_css_class("app-empty");
    empty.add_css_class("app-card");
    empty.set_valign(gtk::Align::Center);
    empty.append(&gtk::Image::from_icon_name("folder-documents-symbolic"));
    empty.append(&gtk::Label::new(Some("No documents yet")));
    let make = button("New document", Some("primary"));
    make.set_halign(gtk::Align::Center);
    empty.append(&make);
    empty
}

fn hud() -> gtk::Box {
    let picture = gtk::Box::new(gtk::Orientation::Vertical, 0);
    picture.add_css_class("gallery-picture");
    picture.set_size_request(-1, 110);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    bar.add_css_class("app-hud");
    bar.set_valign(gtk::Align::End);
    bar.set_vexpand(true);
    let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
    bar.append(&play);
    bar.append(&gtk::Label::new(Some("1:24")));
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    scale.set_value(0.35);
    scale.set_hexpand(true);
    bar.append(&scale);
    bar.append(&gtk::Label::new(Some("3:58")));
    let volume = gtk::Button::from_icon_name("audio-volume-high-symbolic");
    volume.add_css_class("flat");
    bar.append(&volume);
    picture.append(&bar);
    picture
}

/// November 2026, Monday first: 26 October to 6 December, the 3rd today, the 12th picked, events on a few days.
fn month() -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("app-card");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    top.append(&heading("November 2026"));
    let tag = gtk::Label::new(Some("now"));
    tag.add_css_class("app-tag");
    tag.add_css_class("now");
    tag.set_valign(gtk::Align::Center);
    top.append(&tag);
    card.append(&top);
    let grid = gtk::Grid::builder()
        .row_spacing(2)
        .column_spacing(4)
        .build();
    for (column, name) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        .iter()
        .enumerate()
    {
        let label = gtk::Label::new(Some(name));
        label.add_css_class("gallery-note");
        grid.attach(&label, column as i32, 0, 1, 1);
    }
    for cell in 0..42 {
        let (number, other) = match cell {
            0..=5 => (26 + cell, true),
            6..=35 => (cell - 5, false),
            _ => (cell - 35, true),
        };
        let day = gtk::Button::with_label(&number.to_string());
        day.add_css_class("app-day");
        if other {
            day.add_css_class("other");
        } else {
            match number {
                3 => day.add_css_class("today"),
                12 => day.add_css_class("selected"),
                _ => {}
            }
            if [3, 9, 18, 24].contains(&number) {
                day.add_css_class("event");
            }
        }
        grid.attach(&day, cell % 7, 1 + cell / 7, 1, 1);
    }
    card.append(&grid);
    let chip = gtk::Button::with_label("Design review · 14:00");
    chip.add_css_class("app-event");
    chip.set_halign(gtk::Align::Start);
    card.append(&chip);
    card
}

/// A text field, a filled one, a dropdown and a short multi-line field, as an event editor has them.
fn fields() -> (gtk::Box, gtk::DropDown) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("app-card");
    card.append(&heading("Fields"));
    let title = gtk::Entry::builder().placeholder_text("Title").build();
    card.append(&title);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let place = gtk::Entry::builder().text("Studio").hexpand(true).build();
    line.append(&place);
    let calendar = gtk::DropDown::from_strings(&["Work", "Home", "Birthdays"]);
    line.append(&calendar);
    card.append(&line);
    let notes = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    notes.buffer().set_text("Bring the printed plans.");
    let field = gtk::ScrolledWindow::builder()
        .child(&notes)
        .min_content_height(56)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    field.add_css_class("app-field");
    card.append(&field);
    (card, calendar)
}

fn build(
    application: &gtk::Application,
    open_popover: bool,
    open_alert: bool,
    open_dropdown: bool,
) {
    app::install(CSS);
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title("Gallery")
        .default_width(1180)
        .default_height(720)
        .build();
    window.add_css_class("gallery");
    app::adopt(&window);
    let none = gtk::gio::SimpleAction::new("none", None);
    application.add_action(&none);

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search")
        .build();
    search.set_size_request(200, -1);
    let (popover_button, popover) = popover_button();
    Header::new("Gallery")
        .subtitle("Every class of the app sheet")
        .segmented(&app::segmented(&["Day", "Week", "Month"]))
        .end(&menu())
        .end(&popover_button)
        .search(&search)
        .install(&window);

    let left = gtk::Box::new(gtk::Orientation::Vertical, 16);
    left.append(&heading("Buttons"));
    left.append(&buttons());
    left.append(&heading("Controls"));
    left.append(&controls_card());
    left.append(&heading("Media"));
    left.append(&hud());
    let right = gtk::Box::new(gtk::Orientation::Vertical, 16);
    right.set_size_request(320, -1);
    right.append(&month());
    right.append(&empty());
    let (fields, dropdown) = fields();
    right.append(&fields);
    let pane = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    pane.add_css_class("gallery-pane");
    left.set_hexpand(true);
    pane.append(&left);
    pane.append(&right);

    pane.add_css_class("app-content");
    pane.set_hexpand(true);
    let main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    main.append(&sidebar());
    main.append(&pane);
    window.set_child(Some(&main));
    window.present();

    if open_popover {
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            popover.popup();
        });
    }
    if open_dropdown {
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            dropdown.activate();
        });
    }
    if open_alert {
        let window = window.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            gtk::AlertDialog::builder()
                .message("Delete “Groceries”?")
                .detail("It goes to the Trash.")
                .buttons(["Cancel", "Delete"])
                .default_button(1)
                .cancel_button(0)
                .build()
                .show(Some(&window));
        });
    }
}

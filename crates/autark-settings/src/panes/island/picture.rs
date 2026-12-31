//! The Island page's picture: the top of the screen with the Island on it, opening when it is switched on and going
//! back into the bar when it is switched off.

use gtk::glib;
use gtk::prelude::*;

use crate::ui::live;

/// How long it takes to open or close, in ms.
const OPENS: u32 = 340;

#[derive(Clone)]
pub struct Picture {
    pub frame: gtk::Overlay,
    shown: gtk::Revealer,
    island: gtk::Stack,
}

fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label
}

/// The cover of the track the Island is playing: a sea under a sky.
fn cover(size: i32) -> gtk::Box {
    let cover = gtk::Box::new(gtk::Orientation::Vertical, 0);
    cover.add_css_class("mini-cover");
    cover.set_size_request(size, size);
    cover.set_valign(gtk::Align::Center);
    cover.set_halign(gtk::Align::Start);
    cover
}

fn icon(name: &str) -> gtk::Image {
    gtk::Image::from_icon_name(name)
}

/// The bar the Island is part of: the date and the time, as they are now.
fn bar() -> gtk::Box {
    let now = |format: &str| {
        glib::DateTime::now_local()
            .and_then(|now| now.format(format))
            .map(|text| text.to_string())
            .unwrap_or_default()
    };
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.add_css_class("mini-bar");
    bar.set_valign(gtk::Align::Start);
    let date = words(&now("%a %-d %b"), "mini-bar-words");
    date.set_hexpand(true);
    date.set_xalign(0.0);
    bar.append(&date);
    bar.append(&words(&now("%H:%M"), "mini-bar-words"));
    bar
}

/// The Island as a pill in the bar.
fn closed() -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.add_css_class("mini-closed");
    line.set_size_request(300, 30);
    line.append(&cover(20));
    let title = words("Low Tide", "mini-words");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    line.append(&title);
    line.append(&words("12 min", "mini-words"));
    line
}

/// The Island open: what plays, and its pages along the bottom.
fn open() -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.add_css_class("mini-open");
    column.set_size_request(380, 148);
    let playing = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    playing.append(&cover(56));
    let title = words("Low Tide", "mini-title");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    playing.append(&title);
    playing.append(&icon("media-playback-pause-symbolic"));
    playing.append(&icon("media-skip-forward-symbolic"));
    column.append(&playing);
    let pages = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    pages.set_homogeneous(true);
    pages.set_vexpand(true);
    pages.set_valign(gtk::Align::End);
    for page in ["Controls", "Clipboard", "Files", "Timer", "Tools"] {
        pages.append(&words(page, "mini-page"));
    }
    column.append(&pages);
    column
}

impl Picture {
    pub fn new(on: bool) -> Picture {
        let frame = live::picture(live::SCENE);
        frame.add_overlay(&bar());
        let island = gtk::Stack::new();
        island.add_css_class("mini-island");
        island.set_overflow(gtk::Overflow::Hidden);
        island.set_hhomogeneous(false);
        island.set_vhomogeneous(false);
        island.set_interpolate_size(true);
        island.set_transition_type(gtk::StackTransitionType::Crossfade);
        island.set_transition_duration(OPENS);
        island.add_named(&closed(), Some("closed"));
        island.add_named(&open(), Some("open"));
        let shown = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(OPENS)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(2)
            .child(&island)
            .build();
        island.set_visible_child_name(if on { "open" } else { "closed" });
        shown.set_reveal_child(on);
        frame.add_overlay(&shown);
        // A drawing of the Island: nothing in it to read out or press.
        shown.set_can_target(false);
        Picture {
            frame,
            shown,
            island,
        }
    }

    pub fn set(&self, on: bool) {
        self.shown.set_reveal_child(on);
        self.island
            .set_visible_child_name(if on { "open" } else { "closed" });
    }
}

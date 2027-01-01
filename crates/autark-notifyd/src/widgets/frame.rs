//! A widget's card on the desktop, its size and header, and the states they share.

use gtk::glib;
use gtk::prelude::*;

use super::grid::Size;

static ICONS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));

/// Adds the widgets' Lucide icons (`icons/README.md`) to the icon theme. Called once the display is open.
pub fn install_icons() {
    match gtk::gio::Resource::from_data(&glib::Bytes::from_static(ICONS)) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => {
            eprintln!("notifyd: icons: {err}");
            return;
        }
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_resource_path("/org/autark/notifyd/icons");
    }
}

/// One of the widgets' icons. The words beside it say the same, so a screen reader passes it by.
pub fn sign(name: &str, size: i32) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(format!("lucide-{name}-symbolic"))
        .pixel_size(size)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

pub struct Frame {
    pub card: gtk::Box,
    /// Under the header.
    pub body: gtk::Box,
    header: gtk::Box,
}

/// A card of `size` headed by `title`, beside `icon` on a tile of the system colour `tint` (`sys_blue`).
pub fn frame(size: Size, icon: &str, tint: &str, title: &str) -> Frame {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    card.add_css_class("card");
    card.add_css_class("widget-card");
    card.add_css_class(size.key());
    card.update_property(&[gtk::accessible::Property::Label(title)]);

    let tile = sign(icon, 12);
    tile.add_css_class("widget-tile");
    tile.add_css_class(tint);
    let name = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    name.add_css_class("widget-title");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.append(&tile);
    header.append(&name);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
    body.set_vexpand(true);
    card.append(&header);
    card.append(&body);
    Frame { card, body, header }
}

/// `card` in a place of exactly `wide` by `high`: what does not fit is cut off, so that no card lies over another.
pub fn slot(card: &gtk::Widget, wide: i32, high: i32) -> gtk::Overlay {
    let floor = gtk::Box::new(gtk::Orientation::Vertical, 0);
    floor.set_size_request(wide, high);
    let slot = gtk::Overlay::builder().child(&floor).build();
    slot.add_css_class("widget-slot");
    slot.set_overflow(gtk::Overflow::Hidden);
    slot.add_overlay(card);
    slot.set_clip_overlay(card, true);
    slot
}

impl Frame {
    /// At the header's right.
    pub fn accessory(&self, widget: &impl IsA<gtk::Widget>) {
        self.header.append(widget);
    }
}

/// Nothing to show: one quiet line.
pub fn quiet(line: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(line)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(1)
        .hexpand(true)
        .build();
    label.add_css_class("widget-quiet");
    label
}

//! A tile of the Control Center: a round badge with a glyph, a name, and a line under it. It is lit while its thing is on.

use gtk::prelude::*;

use super::state::Tile;

pub struct TileView {
    pub button: gtk::Button,
    sub: gtk::Label,
}

impl TileView {
    pub fn new(icon: &str, title: &str) -> Self {
        let glyph = gtk::Image::from_icon_name(icon);
        glyph.set_pixel_size(18);
        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        badge.add_css_class("control-badge");
        badge.set_valign(gtk::Align::Center);
        badge.set_size_request(34, 34);
        glyph.set_halign(gtk::Align::Center);
        glyph.set_hexpand(true);
        badge.set_hexpand(false);
        badge.set_halign(gtk::Align::Start);
        badge.append(&glyph);

        let name = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        name.add_css_class("control-name");
        let sub = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(12)
            .build();
        sub.add_css_class("control-sub");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        text.append(&name);
        text.append(&sub);

        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&badge);
        content.append(&text);
        let button = gtk::Button::builder().child(&content).build();
        button.add_css_class("control-tile");
        button.set_hexpand(true);
        Self { button, sub }
    }

    /// Shows `tile`; a tile with nothing to say (no such device) is left out.
    pub fn show(&self, tile: Option<&Tile>) {
        self.button.set_visible(tile.is_some());
        let Some(tile) = tile else { return };
        if tile.on {
            self.button.add_css_class("on");
        } else {
            self.button.remove_css_class("on");
        }
        if self.sub.label() != tile.sub {
            self.sub.set_label(&tile.sub);
        }
    }
}

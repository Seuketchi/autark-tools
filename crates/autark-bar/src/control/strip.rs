//! The now-playing strip: the cover, the track, and pause and next. Hidden while no player runs. The cover is read only
//! while the panel is open, so a track change with the panel closed costs nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use super::state::play_icon;
use crate::island::pages::music::{cover_path, load_cover};
use crate::mpris::{self, Command, Summary};
use crate::speak;

pub struct Strip {
    pub widget: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    play: gtk::Button,
    next: gtk::Button,
    open: Cell<bool>,
    /// The cover URL on show, so the same one isn't read twice.
    shown: RefCell<String>,
    /// Bumped by each read, so a slow one can't put an old cover over a new track.
    reading: Cell<u32>,
}

fn round(icon: &str, tip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tip));
    button.add_css_class("control-round");
    button.set_valign(gtk::Align::Center);
    button
}

impl Strip {
    pub fn new() -> Rc<Self> {
        let cover = gtk::Image::from_icon_name("lucide-music-symbolic");
        cover.set_pixel_size(44);
        cover.add_css_class("control-cover");
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(18)
            .build();
        title.add_css_class("control-name");
        let artist = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(18)
            .build();
        artist.add_css_class("control-sub");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        text.append(&title);
        text.append(&artist);
        let play = round(play_icon(false), "Play");
        speak::name(&play, "Play");
        let next = round("lucide-skip-forward-symbolic", "Next");
        speak::name(&next, "Next track");

        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        widget.add_css_class("control-strip");
        for part in [
            cover.upcast_ref::<gtk::Widget>(),
            text.upcast_ref(),
            play.upcast_ref(),
            next.upcast_ref(),
        ] {
            widget.append(part);
        }
        play.connect_clicked(|_| mpris::hub().command(Command::PlayPause));
        next.connect_clicked(|_| mpris::hub().command(Command::Next));
        let strip = Rc::new(Self {
            widget,
            cover,
            title,
            artist,
            play,
            next,
            open: Cell::new(false),
            shown: RefCell::default(),
            reading: Cell::new(0),
        });
        strip.show(&mpris::hub().summary().get());
        strip
    }

    /// The panel opens or closes; opening reads the cover that is due.
    pub fn set_open(self: &Rc<Self>, open: bool) {
        self.open.set(open);
        if open {
            self.show(&mpris::hub().summary().get());
        }
    }

    pub fn show(self: &Rc<Self>, summary: &Summary) {
        self.widget.set_visible(summary.present);
        if !summary.present {
            return;
        }
        let title = if summary.title.is_empty() {
            summary.identity.as_str()
        } else {
            summary.title.as_str()
        };
        self.title.set_label(title);
        self.artist.set_label(&summary.artist);
        self.artist.set_visible(!summary.artist.is_empty());
        self.play.set_icon_name(play_icon(summary.playing));
        let play = if summary.playing { "Pause" } else { "Play" };
        self.play.set_tooltip_text(Some(play));
        speak::name(&self.play, play);
        self.play.set_sensitive(summary.can_control);
        self.next.set_sensitive(summary.can_next);
        if self.open.get() {
            self.load_cover(&summary.art_url);
        }
    }

    fn load_cover(self: &Rc<Self>, url: &str) {
        if *self.shown.borrow() == url {
            return;
        }
        *self.shown.borrow_mut() = url.to_owned();
        let token = self.reading.get().wrapping_add(1);
        self.reading.set(token);
        let Some(path) = cover_path(url) else {
            self.cover.set_icon_name(Some("lucide-music-symbolic"));
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let cover = gtk::gio::spawn_blocking(move || load_cover(&path))
                .await
                .ok()
                .flatten();
            let Some(strip) = weak.upgrade() else { return };
            if strip.reading.get() != token {
                return;
            }
            match cover {
                Some(cover) => strip.cover.set_paintable(Some(&cover.texture())),
                None => strip.cover.set_icon_name(Some("lucide-music-symbolic")),
            }
        });
    }
}

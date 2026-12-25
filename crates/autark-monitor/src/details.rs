//! Details of one app, in the sheet's place.

use std::cell::RefCell;

use gtk::prelude::*;

use crate::stats::model::Pick;
use crate::window::{View, picked_app};

pub struct Details {
    root: gtk::Box,
    name: gtk::Label,
    /// The app it is open on, by `App::id`.
    app: RefCell<Option<String>>,
    #[cfg(test)]
    pub closes: std::cell::Cell<u32>,
}

impl Details {
    pub fn new(on_close: impl Fn() + 'static) -> Self {
        let name = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        name.add_css_class("details-name");
        let done = gtk::Button::with_label("Done");
        done.add_css_class("primary");
        done.set_valign(gtk::Align::Center);
        done.connect_clicked(move |_| on_close());
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&name);
        head.append(&done);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("details");
        root.set_vexpand(true);
        root.append(&head);
        Self {
            root,
            name,
            app: RefCell::default(),
            #[cfg(test)]
            closes: std::cell::Cell::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn open(&self, pick: &Pick) {
        self.app.replace(picked_app(pick).map(str::to_owned));
    }

    pub fn close(&self) {
        #[cfg(test)]
        self.closes.set(self.closes.get() + 1);
        self.app.replace(None);
    }

    pub fn update(&self, view: &View) {
        let app = self.app.borrow();
        let found = view.snapshot.and_then(|snapshot| {
            snapshot
                .apps
                .iter()
                .find(|found| Some(&found.id) == app.as_ref())
        });
        // An app that has quit keeps its name.
        if let Some(found) = found {
            self.name.set_label(&found.name);
        }
    }
}

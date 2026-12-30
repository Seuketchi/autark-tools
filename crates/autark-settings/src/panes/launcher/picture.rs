//! The Launcher page's picture: the search bar, and what typing the first snippet's keyword brings up.

use gtk::prelude::*;

use crate::ui::live;

#[derive(Clone)]
pub struct Picture {
    pub frame: gtk::Overlay,
    typed: gtk::Label,
    results: gtk::Box,
    name: gtk::Label,
    text: gtk::Label,
    keyword: gtk::Label,
}

fn words(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(40);
    label
}

fn search_icon(class: &str) -> gtk::Image {
    let icon = gtk::Image::from_icon_name("system-search-symbolic");
    icon.add_css_class(class);
    icon
}

impl Picture {
    pub fn new() -> Picture {
        let frame = live::picture(206);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.set_halign(gtk::Align::Center);
        column.set_valign(gtk::Align::Start);
        column.set_margin_top(23);
        column.set_can_target(false);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        bar.add_css_class("mini-search");
        bar.set_size_request(440, 52);
        bar.append(&search_icon("mini-glass"));
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let typed = words("mini-typed");
        let cursor = gtk::Box::new(gtk::Orientation::Vertical, 0);
        cursor.add_css_class("mini-cursor");
        cursor.set_size_request(2, 22);
        cursor.set_valign(gtk::Align::Center);
        line.append(&typed);
        line.append(&cursor);
        bar.append(&line);
        column.append(&bar);

        let results = gtk::Box::new(gtk::Orientation::Vertical, 6);
        results.add_css_class("mini-results");
        let heading = words("mini-heading");
        heading.set_label("Snippets");
        results.append(&heading);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("mini-result");
        let tile = search_icon("mini-tile");
        tile.set_valign(gtk::Align::Center);
        row.append(&tile);
        let both = gtk::Box::new(gtk::Orientation::Vertical, 0);
        both.set_hexpand(true);
        let (name, text) = (words("mini-name"), words("mini-text"));
        both.append(&name);
        both.append(&text);
        row.append(&both);
        let keyword = words("mini-keyword");
        row.append(&keyword);
        results.append(&row);
        column.append(&results);
        frame.add_overlay(&column);
        Picture {
            frame,
            typed,
            results,
            name,
            text,
            keyword,
        }
    }

    /// Shows the first of `snippets` that has a name and text, as `(name, keyword, text)`; without one, an empty bar.
    pub fn show(&self, snippets: &[(String, String, String)]) {
        let found = snippets
            .iter()
            .find(|(name, _, text)| !name.is_empty() && !text.is_empty());
        self.results.set_visible(found.is_some());
        let Some((name, keyword, text)) = found else {
            self.typed.set_label("");
            return;
        };
        self.typed
            .set_label(if keyword.is_empty() { name } else { keyword });
        self.name.set_label(name);
        self.text
            .set_label(&text.split_whitespace().collect::<Vec<_>>().join(" "));
        self.keyword.set_label(keyword);
    }
}

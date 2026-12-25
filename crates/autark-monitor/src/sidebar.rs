//! The sidebar: the pages, and each one's figure.

use std::rc::Rc;

use gtk::prelude::*;

use crate::stats::model::{self, Page};
use crate::window::{View, has_card};

pub struct Sidebar {
    root: gtk::Box,
    pages: Vec<(Page, gtk::Button, gtk::Box, gtk::Label)>,
}

impl Sidebar {
    pub fn new(on_page: impl Fn(Page) + 'static) -> Self {
        let on_page = Rc::new(on_page);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("resources");
        let pages = Page::ALL
            .into_iter()
            .map(|page| {
                let name = gtk::Label::builder()
                    .label(page.title())
                    .xalign(0.0)
                    .hexpand(true)
                    .build();
                let figure = gtk::Label::new(None);
                figure.add_css_class("figure");
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                line.add_css_class("resource-name");
                line.append(&name);
                line.append(&figure);
                let whole = gtk::Box::new(gtk::Orientation::Vertical, 0);
                whole.append(&line);
                let button = gtk::Button::builder().child(&whole).build();
                button.add_css_class("resource");
                let on_page = on_page.clone();
                button.connect_clicked(move |_| on_page(page));
                root.append(&button);
                (page, button, line, figure)
            })
            .collect();
        Self { root, pages }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        let listed = Page::listed(has_card(view.snapshot));
        for (page, button, line, figure) in &self.pages {
            button.set_visible(listed.contains(page));
            if view.page == *page {
                line.add_css_class("current");
            } else {
                line.remove_css_class("current");
            }
            figure.set_label(&figure_of(view, *page));
            // Narrow, the figure goes under the name.
            line.set_orientation(if view.narrow {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
            figure.set_xalign(0.0);
            line.set_spacing(if view.narrow { 0 } else { 8 });
            button.set_tooltip_text(view.narrow.then(|| page.title()));
        }
    }
}

/// A page's figure: the ports are counted by Activity, the others come with the readings.
fn figure_of(view: &View, page: Page) -> String {
    match view.snapshot {
        Some(snapshot) => model::figure(page, snapshot, view.ports_count),
        None if page == Page::Ports => view
            .ports_count
            .map_or_else(String::new, |ports| ports.to_string()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use autark_common::stats::{Cpu, Snapshot};

    use super::*;
    use crate::stats::Event;
    use crate::window::State;

    #[test]
    fn before_the_first_figures_only_the_ports_are_counted() {
        let mut state = State::default();
        let waiting = |page| {
            figure_of(
                &View {
                    ports_count: Some(4),
                    ..View::of(&state)
                },
                page,
            )
        };
        assert_eq!(waiting(Page::Processor), "");
        assert_eq!(waiting(Page::Ports), "4");
        state.receive(Event::Snapshot(Box::new(Snapshot {
            cpu: Cpu {
                total: 92.0,
                ..Cpu::default()
            },
            ..Snapshot::default()
        })));
        assert_eq!(figure_of(&View::of(&state), Page::Processor), "92%");
    }
}

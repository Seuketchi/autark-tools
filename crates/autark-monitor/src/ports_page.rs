//! The Ports page: what listens, and the app behind each port with a Stop.

use gtk::pango;
use gtk::prelude::*;

use crate::table::{headings, list, text_cells};
use crate::window::{ListCallbacks, View, patch};

pub struct PortsPage {
    root: gtk::Box,
    columns: gtk::Box,
    rows: gtk::Box,
    calls: ListCallbacks,
}

impl PortsPage {
    pub fn new(calls: ListCallbacks) -> Self {
        let (root, first_column, columns, rows) = list(&calls);
        first_column.set_label("APP");
        Self {
            root,
            columns,
            rows,
            calls,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        let columns = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        headings(
            &columns,
            &[("Port", 90), ("Protocol", 90), ("Address", 160), ("", 90)],
        );
        self.fill(view, &rows);
        patch(&self.rows, &rows);
        patch(&self.columns, &columns);
    }

    fn fill(&self, view: &View, out: &gtk::Box) {
        let note = |text: &str| {
            let note = gtk::Label::builder().label(text).xalign(0.0).build();
            note.add_css_class("note");
            out.append(&note);
        };
        let Some(ports) = view.ports else {
            note("Looking…");
            return;
        };
        let root = crate::ports::proc_root();
        let query = view.query.to_lowercase();
        let named = |pid: u32| -> String {
            view.snapshot
                .and_then(|snapshot| {
                    snapshot
                        .apps
                        .iter()
                        .find(|app| app.processes.iter().any(|process| process.pid == pid))
                        .map(|app| app.name.clone())
                })
                .or_else(|| {
                    std::fs::read_to_string(root.join(pid.to_string()).join("comm"))
                        .ok()
                        .map(|name| name.trim().to_owned())
                })
                .unwrap_or_else(|| "—".to_owned())
        };
        let entries: Vec<(&crate::ports::Entry, String)> = ports
            .iter()
            .map(|entry| {
                let name = entry.pid.map_or_else(|| "—".to_owned(), &named);
                (entry, name)
            })
            .filter(|(entry, name)| {
                query.is_empty()
                    || entry.port.to_string().contains(&query)
                    || name.to_lowercase().contains(&query)
            })
            .collect();
        if entries.is_empty() {
            note("Nothing is listening");
        }
        for (entry, name) in entries {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("row");
            // Its Stop is for this pid: a row with another is another row.
            row.set_widget_name(&format!(
                "port:{:?}:{}:{:?}",
                entry.pid, entry.port, entry.proto
            ));
            let label = gtk::Label::builder()
                .label(&name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::End)
                .tooltip_text(entry.pid.map_or(String::new(), |pid| format!("pid {pid}")))
                .build();
            label.add_css_class("name");
            row.append(&label);
            text_cells(
                &row,
                vec![
                    (entry.port.to_string(), 90),
                    (entry.proto.label().to_owned(), 90),
                    (entry.address.clone(), 160),
                ],
            );
            let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            holder.set_size_request(90, -1);
            // Columns keep their width; a button that expands would take it from the others.
            holder.set_hexpand(false);
            let stop = gtk::Button::with_label("Stop");
            stop.add_css_class("stop-button");
            stop.set_halign(gtk::Align::End);
            stop.set_hexpand(true);
            stop.set_valign(gtk::Align::Center);
            // Off for a desktop service, and the tip says so.
            let kept = crate::ports::kept(&root, entry.pid);
            stop.set_sensitive(entry.pid.is_some() && kept.is_none());
            let ask = format!("Ask {name} to end (SIGTERM)");
            stop.set_tooltip_text(Some(kept.unwrap_or(&ask)));
            if let Some(pid) = entry.pid {
                let changed = self.calls.on_changed.clone();
                stop.connect_clicked(move |_| {
                    if let Err(err) = crate::ports::stop(pid) {
                        eprintln!("monitor: stopping {pid}: {err}");
                    }
                    changed();
                });
            }
            holder.append(&stop);
            row.append(&holder);
            out.append(&row);
        }
    }
}

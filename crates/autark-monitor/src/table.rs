//! The app list: a row per app, and under an open one its processes.

use gtk::prelude::*;
use gtk::{pango, prelude::GestureSingleExt};

use autark_common::stats::App;
use autark_common::theme;

use crate::stats::model::{Page, Pick};
use crate::window::{ListCallbacks, View, app_icon, bytes, matches, patch, rate};

/// One measurement in a row: the text, a width, and an optional bar from 0 to 100.
struct Measure {
    text: String,
    width: i32,
    bar: Option<(f64, bool)>,
}

pub struct Table {
    root: gtk::Box,
    first_column: gtk::Label,
    columns: gtk::Box,
    rows: gtk::Box,
    calls: ListCallbacks,
}

impl Table {
    pub fn new(calls: ListCallbacks) -> Self {
        let (root, first_column, columns, rows) = list(&calls);
        Self {
            root,
            first_column,
            columns,
            rows,
            calls,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    #[cfg(test)]
    pub fn rows(&self) -> &gtk::Box {
        &self.rows
    }

    #[cfg(test)]
    pub fn columns(&self) -> &gtk::Box {
        &self.columns
    }

    /// Shows the latest. What is built goes into fresh boxes first, then onto the list's own rows, where a row that is
    /// still there is kept and only its text changes: a click or the keyboard focus on it outlives the update.
    pub fn update(&self, view: &View) {
        let columns = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.fill(view, &columns, &rows);
        patch(&self.rows, &rows);
        patch(&self.columns, &columns);
    }

    fn fill(&self, view: &View, out_columns: &gtk::Box, out_rows: &gtk::Box) {
        let Some(snapshot) = view.snapshot else {
            return;
        };
        let page = view.page;
        let columns: &[(&str, i32)] = match page {
            Page::Processor => &[("% CPU", 110), ("Processes", 100), ("Memory", 110)],
            Page::Memory => &[("Memory", 120), ("% of RAM", 100), ("Processes", 100)],
            Page::Energy => &[("Energy impact", 170), ("Power", 90), ("% CPU", 90)],
            Page::Disk => &[("Read", 120), ("Written", 120), ("Processes", 100)],
            Page::Network | Page::Ports => &[("Received", 130), ("Sent", 130)],
            // The card's list is not built yet.
            Page::Card => return,
        };
        self.first_column.set_label(if page == Page::Network {
            "INTERFACE"
        } else {
            "APP"
        });
        headings(out_columns, columns);

        if page == Page::Network {
            let cells = vec![
                cell(rate(snapshot.network.read as f64), 130),
                cell(rate(snapshot.network.write as f64), 130),
            ];
            out_rows.append(&self.row(view, None, "All network interfaces", None, cells));
            let note = gtk::Label::builder()
                .label("Per-app network needs a kernel probe; it comes after the first release.")
                .xalign(0.0)
                .build();
            note.add_css_class("note");
            out_rows.append(&note);
            return;
        }
        let query = view.query.to_lowercase();
        let total_cpu: f64 = snapshot.apps.iter().map(|app| app.cpu).sum();
        let impact = |app: &App| match (&snapshot.power, app.watts) {
            (Some(power), Some(watts)) if power.watts > 0.0 => watts / power.watts * 100.0,
            _ if total_cpu > 0.0 => app.cpu / total_cpu * 100.0,
            _ => 0.0,
        };
        let mut apps: Vec<&App> = snapshot
            .apps
            .iter()
            .filter(|app| matches(app, &query))
            .collect();
        let key = |app: &App| match page {
            Page::Processor => app.cpu,
            Page::Memory => app.memory as f64,
            Page::Energy => impact(app),
            _ => (app.disk.read + app.disk.write) as f64,
        };
        apps.sort_by(|a, b| key(b).total_cmp(&key(a)));
        let total_memory = snapshot.memory.total.max(1) as f64;
        for app in apps {
            let cells = match page {
                Page::Processor => vec![
                    cell(format!("{:.1}", app.cpu), 110),
                    cell(app.processes.len().to_string(), 100),
                    cell(bytes(app.memory), 110),
                ],
                Page::Memory => vec![
                    cell(bytes(app.memory), 120),
                    cell(
                        format!("{:.1}%", app.memory as f64 * 100.0 / total_memory),
                        100,
                    ),
                    cell(app.processes.len().to_string(), 100),
                ],
                Page::Energy => {
                    let value = impact(app);
                    vec![
                        Measure {
                            text: format!("{value:.1}"),
                            width: 170,
                            bar: Some((value, value > 40.0)),
                        },
                        cell(
                            app.watts
                                .map_or("—".to_owned(), |watts| format!("{watts:.1} W")),
                            90,
                        ),
                        cell(format!("{:.1}", app.cpu), 90),
                    ]
                }
                _ => vec![
                    cell(rate(app.disk.read as f64), 120),
                    cell(rate(app.disk.write as f64), 120),
                    cell(app.processes.len().to_string(), 100),
                ],
            };
            let flag = view.history.flag(&app.id);
            out_rows.append(&self.row(view, Some(app), &app.name, flag.as_deref(), cells));
            if !view.expanded.contains(&Pick::App(app.id.clone())) {
                continue;
            }
            for process in &app.processes {
                let cells = match page {
                    Page::Processor => vec![
                        cell(format!("{:.1}", process.cpu), 110),
                        cell(String::new(), 100),
                        cell(bytes(process.memory), 110),
                    ],
                    Page::Memory => vec![
                        cell(bytes(process.memory), 120),
                        cell(
                            format!("{:.1}%", process.memory as f64 * 100.0 / total_memory),
                            100,
                        ),
                        cell(String::new(), 100),
                    ],
                    Page::Energy => {
                        let share = if app.cpu > 0.0 {
                            process.cpu / app.cpu
                        } else {
                            0.0
                        };
                        let value = impact(app) * share;
                        vec![
                            Measure {
                                text: format!("{value:.1}"),
                                width: 170,
                                bar: Some((value, false)),
                            },
                            cell(
                                app.watts.map_or(String::new(), |watts| {
                                    format!("{:.1} W", watts * share)
                                }),
                                90,
                            ),
                            cell(format!("{:.1}", process.cpu), 90),
                        ]
                    }
                    _ => vec![
                        cell(String::new(), 120),
                        cell(String::new(), 120),
                        cell(String::new(), 100),
                    ],
                };
                out_rows.append(&process_row(&process.name, process.pid, cells));
            }
        }
    }

    /// An app's row, or with no app a row that only says something.
    fn row(
        &self,
        view: &View,
        app: Option<&App>,
        name: &str,
        flag: Option<&str>,
        cells: Vec<Measure>,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("row");
        if let Some(app) = app {
            row.set_widget_name(&format!("app:{}", app.id));
            if matches!(view.pick, Some(Pick::App(id)) if *id == app.id) {
                row.add_css_class("selected");
            }
            let open = view.expanded.contains(&Pick::App(app.id.clone()));
            let chevron = gtk::Button::from_icon_name(if open {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            });
            chevron.add_css_class("chevron");
            chevron.add_css_class("flat");
            chevron.set_sensitive(!app.processes.is_empty());
            let (expand, pick) = (self.calls.on_expand.clone(), Pick::App(app.id.clone()));
            chevron.connect_clicked(move |_| expand(pick.clone()));
            row.append(&chevron);
            row.append(&app_icon(app, 22));
        }
        let name_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        name_box.set_hexpand(true);
        let label = gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        label.add_css_class("name");
        name_box.append(&label);
        if let Some(flag) = flag {
            let chip = gtk::Label::new(Some(flag));
            chip.add_css_class("flag");
            name_box.append(&chip);
        }
        row.append(&name_box);
        append_cells(&row, cells);
        if let Some(app) = app {
            clicks(&row, Pick::App(app.id.clone()), &self.calls);
        }
        row
    }
}

/// The frame of a list: its headings over its rows, which scroll. Also the ports list's.
pub fn list(calls: &ListCallbacks) -> (gtk::Box, gtk::Label, gtk::Box, gtk::Box) {
    let first_column = gtk::Label::builder().xalign(0.0).hexpand(true).build();
    let columns = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let heading_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    heading_row.add_css_class("columns");
    heading_row.append(&first_column);
    heading_row.append(&columns);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("rows");
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&rows)
        .build();
    let pointer = gtk::EventControllerMotion::new();
    let hold = calls.on_hold.clone();
    pointer.connect_enter(move |_, _, _| hold(true));
    let hold = calls.on_hold.clone();
    pointer.connect_leave(move |_| hold(false));
    scroller.add_controller(pointer);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_vexpand(true);
    root.append(&heading_row);
    root.append(&scroller);
    (root, first_column, columns, rows)
}

/// Picks on a click, opens on a double click, and asks for the menu on a right click. The handlers live as long as the
/// row, so the row's name has to say what `pick` is.
fn clicks(row: &gtk::Box, pick: Pick, calls: &ListCallbacks) {
    let click = gtk::GestureClick::new();
    let (on_pick, on_activate) = (calls.on_pick.clone(), calls.on_activate.clone());
    let picked = pick.clone();
    click.connect_released(move |_, presses, _, _| {
        if presses == 2 {
            on_activate(picked.clone());
        } else {
            on_pick(picked.clone());
        }
    });
    row.add_controller(click);
    let menu = gtk::GestureClick::new();
    menu.set_button(gtk::gdk::BUTTON_SECONDARY);
    let on_context = calls.on_context.clone();
    menu.connect_pressed(move |gesture, _, x, y| {
        if let Some(row) = gesture.widget() {
            on_context(pick.clone(), &row, x, y);
        }
    });
    row.add_controller(menu);
}

pub fn headings(out: &gtk::Box, columns: &[(&str, i32)]) {
    for (label, width) in columns {
        let header = gtk::Label::builder()
            .label(label.to_uppercase())
            .xalign(1.0)
            .width_request(*width)
            .build();
        out.append(&header);
    }
}

/// Cells of plain text, each with its width.
pub fn text_cells(row: &gtk::Box, cells: Vec<(String, i32)>) {
    append_cells(
        row,
        cells
            .into_iter()
            .map(|(text, width)| cell(text, width))
            .collect(),
    );
}

fn cell(text: String, width: i32) -> Measure {
    Measure {
        text,
        width,
        bar: None,
    }
}

fn append_cells(row: &gtk::Box, cells: Vec<Measure>) {
    for cell in cells {
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        holder.set_size_request(cell.width, -1);
        // Columns keep their width; only the name stretches.
        holder.set_hexpand(false);
        if let Some((value, warm)) = cell.bar {
            let bar = meter((value * 1.4).min(100.0), warm);
            bar.set_size_request(70, 6);
            bar.set_valign(gtk::Align::Center);
            holder.append(&bar);
        }
        let label = gtk::Label::builder()
            .label(&cell.text)
            .xalign(1.0)
            .hexpand(true)
            .build();
        label.add_css_class("number");
        holder.append(&label);
        row.append(&holder);
    }
}

fn process_row(name: &str, pid: u32, cells: Vec<Measure>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class("row");
    row.add_css_class("process");
    row.set_widget_name(&format!("pid:{pid}"));
    let label = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .tooltip_text(format!("pid {pid}"))
        .build();
    label.add_css_class("name");
    row.append(&label);
    append_cells(&row, cells);
    row
}

/// A rounded bar filled `value` percent, sage or, when `warm`, amber.
fn meter(value: f64, warm: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    // What it draws is in its draw function, which can't be read back; the name lets a refresh see it is the same.
    area.set_widget_name(&format!("meter:{value:.1}:{warm}"));
    area.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (width as f64, height as f64);
        let rounded = |w: f64| {
            let r = (height / 2.0).min(w / 2.0);
            cr.new_sub_path();
            cr.arc(
                w - r,
                r,
                r,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                r,
                r,
                r,
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            );
            cr.close_path();
        };
        rounded(width);
        let palette = &theme::look().palette;
        theme::set_source(cr, &palette.text, 0.08);
        let _ = cr.fill();
        let filled = width * value.clamp(0.0, 100.0) / 100.0;
        if filled >= 1.0 {
            rounded(filled.max(height));
            theme::set_source(
                cr,
                if warm {
                    &palette.warning
                } else {
                    &palette.accent
                },
                1.0,
            );
            let _ = cr.fill();
        }
    });
    // Built afresh on every refresh; the listener goes with the meter.
    theme::redraw_on_change(&area);
    area
}

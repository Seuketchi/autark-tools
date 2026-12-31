//! The sidebar: the pages, and each one's figure, its word when there is trouble, and its last ten minutes. In a
//! narrow window each is its sign, figure and word, and the name is a tooltip.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::stats::{Pressure, Snapshot};
use autark_common::theme;
use gtk::prelude::*;

use crate::chart::ceiling;
use crate::stats::model::{self, Page};
use crate::stats::{History, Sample};
use crate::window::{View, has_card};

/// The word slot under the name, and how far in it starts: under the name, or nearer the edge for a long word so
/// that the graph beside it keeps its place.
const SLOT: i32 = 98;
const UNDER_NAME: i32 = 24;
const LONG_WORD: i32 = 12;

/// The signs drawn as lines on a 24 grid (the design's `icons`): the pages', and the warning of the line on top.
#[derive(Clone, Copy)]
pub enum Sign {
    Page(Page),
    Warning,
}

/// One stroke of a sign.
enum Stroke {
    Open(&'static [(f64, f64)]),
    Closed(&'static [(f64, f64)]),
    Circle(f64, f64, f64),
    Dot(f64, f64, f64),
    /// The plug's body: from the left corner along the top and round the bottom.
    Plug,
}

fn strokes(sign: Sign) -> &'static [Stroke] {
    use Stroke::{Circle, Closed, Dot, Open, Plug};
    match sign {
        Sign::Page(Page::Processor) => &[
            Closed(&[(7.0, 7.0), (17.0, 7.0), (17.0, 17.0), (7.0, 17.0)]),
            Open(&[(10.0, 3.5), (10.0, 7.0)]),
            Open(&[(14.0, 3.5), (14.0, 7.0)]),
            Open(&[(10.0, 17.0), (10.0, 20.5)]),
            Open(&[(14.0, 17.0), (14.0, 20.5)]),
            Open(&[(3.5, 10.0), (7.0, 10.0)]),
            Open(&[(3.5, 14.0), (7.0, 14.0)]),
            Open(&[(17.0, 10.0), (20.5, 10.0)]),
            Open(&[(17.0, 14.0), (20.5, 14.0)]),
        ],
        Sign::Page(Page::Memory) => &[
            Closed(&[(3.0, 7.5), (21.0, 7.5), (21.0, 15.5), (3.0, 15.5)]),
            Open(&[(7.5, 10.5), (7.5, 12.5)]),
            Open(&[(12.0, 10.5), (12.0, 12.5)]),
            Open(&[(16.5, 10.5), (16.5, 12.5)]),
            Open(&[(6.0, 15.5), (6.0, 18.5)]),
            Open(&[(10.0, 15.5), (10.0, 18.5)]),
            Open(&[(14.0, 15.5), (14.0, 18.5)]),
            Open(&[(18.0, 15.5), (18.0, 18.5)]),
        ],
        Sign::Page(Page::Card) => &[
            Open(&[(3.0, 4.5), (3.0, 19.5)]),
            Open(&[
                (3.0, 7.0),
                (19.0, 7.0),
                (20.5, 8.5),
                (20.5, 15.0),
                (19.0, 16.5),
                (3.0, 16.5),
            ]),
            Circle(13.2, 11.75, 2.7),
            Open(&[(6.5, 16.5), (6.5, 19.0), (11.0, 19.0), (11.0, 16.5)]),
        ],
        Sign::Page(Page::Energy) => &[Closed(&[
            (13.0, 3.0),
            (5.5, 13.5),
            (11.5, 13.5),
            (10.5, 21.0),
            (18.5, 10.5),
            (12.5, 10.5),
        ])],
        Sign::Page(Page::Disk) => &[
            Closed(&[
                (4.0, 14.0),
                (7.0, 5.5),
                (17.0, 5.5),
                (20.0, 14.0),
                (20.0, 18.5),
                (4.0, 18.5),
            ]),
            Open(&[(4.0, 14.0), (20.0, 14.0)]),
            Open(&[(16.0, 16.3), (17.0, 16.3)]),
        ],
        Sign::Page(Page::Network) => &[
            Open(&[(8.0, 19.0), (8.0, 5.0)]),
            Open(&[(4.5, 8.5), (8.0, 5.0), (11.5, 8.5)]),
            Open(&[(16.0, 5.0), (16.0, 19.0)]),
            Open(&[(12.5, 15.5), (16.0, 19.0), (19.5, 15.5)]),
        ],
        Sign::Page(Page::Ports) => &[
            Open(&[(9.0, 3.5), (9.0, 8.0)]),
            Open(&[(15.0, 3.5), (15.0, 8.0)]),
            Plug,
            Open(&[(12.0, 18.0), (12.0, 21.0)]),
        ],
        Sign::Warning => &[
            Closed(&[(12.0, 4.0), (21.0, 19.5), (3.0, 19.5)]),
            Open(&[(12.0, 10.0), (12.0, 14.3)]),
            Dot(12.0, 16.9, 0.9),
        ],
    }
}

/// A sign, 16 px, in the colour of the words around it.
pub fn sign(sign: Sign) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(move |area, cr, width, _| {
        let ink = area.color();
        cr.set_source_rgba(
            ink.red().into(),
            ink.green().into(),
            ink.blue().into(),
            ink.alpha().into(),
        );
        let scale = f64::from(width) / 24.0;
        let at = |(x, y): (f64, f64)| (x * scale, y * scale);
        cr.set_line_width(1.4);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        let path = |points: &[(f64, f64)]| {
            for (i, &point) in points.iter().enumerate() {
                let (x, y) = at(point);
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
        };
        let round = |x: f64, y: f64, radius: f64, from: f64, to: f64| {
            let (x, y) = at((x, y));
            cr.arc(x, y, radius * scale, from, to);
        };
        for stroke in strokes(sign) {
            cr.new_path();
            match *stroke {
                Stroke::Open(points) => path(points),
                Stroke::Closed(points) => {
                    path(points);
                    cr.close_path();
                }
                Stroke::Circle(x, y, radius) | Stroke::Dot(x, y, radius) => {
                    round(x, y, radius, 0.0, std::f64::consts::TAU);
                }
                Stroke::Plug => {
                    path(&[(6.0, 8.0), (18.0, 8.0)]);
                    round(12.0, 12.0, 6.0, 0.0, std::f64::consts::PI);
                    cr.close_path();
                }
            }
            if matches!(stroke, Stroke::Dot(..)) {
                let _ = cr.fill();
            } else {
                let _ = cr.stroke();
            }
        }
    });
    area
}

/// The trouble mark: an 8 px warning dot, ringed in the words' colour.
fn mark() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(8)
        .content_height(8)
        .valign(gtk::Align::Center)
        .build();
    theme::redraw_on_change(&area);
    area.set_draw_func(|area, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        cr.arc(
            width / 2.0,
            height / 2.0,
            width / 2.0 - 0.5,
            0.0,
            std::f64::consts::TAU,
        );
        theme::set_source(cr, &theme::look().palette.warning, 1.0);
        let _ = cr.fill_preserve();
        let ink = area.color();
        cr.set_source_rgba(ink.red().into(), ink.green().into(), ink.blue().into(), 1.0);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    area
}

/// A resource's last ten minutes: a line over a faint fill, 96 by 28.
type Trend = Rc<RefCell<(Vec<f64>, f64)>>;

fn small_graph() -> (gtk::DrawingArea, Trend) {
    let area = gtk::DrawingArea::builder()
        .content_width(96)
        .content_height(28)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::End)
        .hexpand(true)
        .build();
    theme::redraw_on_change(&area);
    let trend = Trend::default();
    let drawn = trend.clone();
    area.set_draw_func(move |_, cr, width, height| {
        let drawn = drawn.borrow();
        let (values, top) = (&drawn.0, drawn.1);
        if values.len() < 2 {
            return;
        }
        let (width, height) = (f64::from(width), f64::from(height));
        let trace = || {
            for (i, &value) in values.iter().enumerate() {
                let x = i as f64 / (values.len() - 1) as f64 * width;
                let y = height - 1.0 - (value / top).clamp(0.0, 1.0) * (height - 2.0);
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
        };
        let ink = &theme::look().palette.text;
        trace();
        cr.line_to(width, height);
        cr.line_to(0.0, height);
        cr.close_path();
        theme::set_source(cr, ink, 0.14);
        let _ = cr.fill();
        cr.set_line_width(1.5);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        trace();
        theme::set_source(cr, ink, 1.0);
        let _ = cr.stroke();
    });
    (area, trend)
}

/// What stands under a resource's name line.
struct Detail {
    row: gtk::Box,
    trouble: gtk::Box,
    word: gtk::Label,
    graph: gtk::DrawingArea,
    trend: Trend,
}

struct Resource {
    page: Page,
    button: gtk::Button,
    /// The sign, name and figure.
    line: gtk::Box,
    name: gtk::Label,
    figure: gtk::Label,
    /// Ports has none: nothing about it changes by the second.
    detail: Option<Detail>,
}

pub struct Sidebar {
    root: gtk::Box,
    resources: Vec<Resource>,
}

impl Resource {
    fn new(page: Page) -> Self {
        let name = gtk::Label::builder()
            .label(page.title())
            .xalign(0.0)
            .hexpand(true)
            .build();
        name.add_css_class("name");
        let figure = gtk::Label::new(None);
        figure.add_css_class("figure");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.add_css_class("resource-name");
        line.append(&sign(Sign::Page(page)));
        line.append(&name);
        line.append(&figure);
        let whole = gtk::Box::new(gtk::Orientation::Vertical, 4);
        whole.append(&line);
        let detail = (page != Page::Ports).then(|| {
            let word = gtk::Label::new(None);
            let trouble = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            trouble.add_css_class("trouble");
            // At the top of its row, beside the graph's upper half.
            trouble.set_valign(gtk::Align::Start);
            trouble.set_size_request(-1, 18);
            trouble.append(&mark());
            trouble.append(&word);
            let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            slot.append(&trouble);
            let (graph, trend) = small_graph();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("resource-detail");
            row.append(&slot);
            row.append(&graph);
            whole.append(&row);
            Detail {
                row,
                trouble,
                word,
                graph,
                trend,
            }
        });
        let button = gtk::Button::builder().child(&whole).build();
        button.add_css_class("resource");
        if detail.is_none() {
            button.add_css_class("plain");
        }
        Self {
            page,
            button,
            line,
            name,
            figure,
            detail,
        }
    }

    fn update(&self, view: &View) {
        let narrow = view.narrow;
        if view.page == self.page {
            self.button.add_css_class("current");
        } else {
            self.button.remove_css_class("current");
        }
        let figure = figure_of(view, self.page);
        self.figure.set_label(&figure);
        self.name.set_visible(!narrow);
        self.line.set_orientation(if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        self.line.set_spacing(if narrow { 0 } else { 8 });
        self.button
            .set_tooltip_text(narrow.then(|| self.page.title()));
        if let Some(whole) = self.button.child().and_downcast::<gtk::Box>() {
            // Narrow, sign, figure and word stand in the middle of the button.
            whole.set_valign(if narrow {
                gtk::Align::Center
            } else {
                gtk::Align::Start
            });
            whole.set_spacing(if narrow { 0 } else { 4 });
        }
        let word = view
            .snapshot
            .and_then(|snapshot| trouble(self.page, snapshot));
        // The accessible name says what a narrow window's button shows as a sign alone.
        let said = [Some(self.page.title()), Some(figure.as_str()), word]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        self.button
            .update_property(&[gtk::accessible::Property::Label(&said)]);
        let Some(detail) = &self.detail else {
            return;
        };
        detail.trouble.set_visible(word.is_some());
        detail.word.set_label(word.unwrap_or_default());
        let long = word.is_some_and(|word| word.len() > 6);
        let inset = if long { LONG_WORD } else { UNDER_NAME };
        detail
            .trouble
            .set_margin_start(if narrow { 0 } else { inset });
        detail.trouble.set_halign(if narrow {
            gtk::Align::Center
        } else {
            gtk::Align::Start
        });
        // "Running low" only just fits the narrow sidebar.
        detail.trouble.set_spacing(match (narrow, long) {
            (false, _) => 6,
            (true, false) => 4,
            (true, true) => 2,
        });
        if let Some(slot) = detail.trouble.parent() {
            slot.set_hexpand(narrow);
            slot.set_halign(if narrow {
                gtk::Align::Center
            } else {
                gtk::Align::Start
            });
            slot.set_size_request(if narrow { -1 } else { SLOT }, -1);
        }
        // Its room is kept while there is nothing to draw: nothing moves when a state changes.
        detail.graph.set_visible(!narrow);
        detail
            .row
            .set_size_request(-1, if narrow { -1 } else { 32 });
        detail.trend.replace(trend(self.page, view.history));
        detail.graph.queue_draw();
    }
}

impl Sidebar {
    pub fn new(on_page: impl Fn(Page) + 'static) -> Self {
        let on_page = Rc::new(on_page);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("resources");
        let resources = Page::ALL
            .into_iter()
            .map(|page| {
                let resource = Resource::new(page);
                let on_page = on_page.clone();
                resource.button.connect_clicked(move |_| on_page(page));
                root.append(&resource.button);
                resource
            })
            .collect();
        Self { root, resources }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        if view.narrow {
            self.root.add_css_class("narrow");
        } else {
            self.root.remove_css_class("narrow");
        }
        let listed = Page::listed(has_card(view.snapshot));
        for resource in &self.resources {
            resource.button.set_visible(listed.contains(&resource.page));
            resource.update(view);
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

/// The word under a page's name, only when there is trouble.
fn trouble(page: Page, snapshot: &Snapshot) -> Option<&'static str> {
    match page {
        Page::Processor => (snapshot.cpu.total >= 85.0).then_some("Busy"),
        Page::Memory => match snapshot.memory.pressure {
            Pressure::Normal => None,
            Pressure::Tight => Some("Tight"),
            Pressure::Low => Some("Running low"),
        },
        Page::Energy => snapshot
            .battery
            .as_ref()
            .filter(|battery| battery.status == "Discharging" && battery.percent <= 20.0)
            .map(|_| "Battery low"),
        Page::Card | Page::Disk | Page::Network | Page::Ports => None,
    }
}

/// A page's last ten minutes and the value at the graph's top.
fn trend(page: Page, history: &History) -> (Vec<f64>, f64) {
    let take =
        |figure: fn(&Sample) -> f64| history.samples.iter().map(figure).collect::<Vec<f64>>();
    let scaled = |values: Vec<f64>, least: f64| {
        let top = ceiling(values.iter().copied().fold(0.0, f64::max), least);
        (values, top)
    };
    match page {
        Page::Processor => (take(|s| s.cpu), 100.0),
        Page::Memory => (take(|s| s.memory), 100.0),
        // Nothing measured is no line, not one at 0 W.
        Page::Energy if history.samples.iter().all(|s| s.watts.is_none()) => (Vec::new(), 1.0),
        Page::Energy => scaled(take(|s| s.watts.unwrap_or(0.0)), 10.0),
        Page::Disk => scaled(take(Sample::disk), 1e6),
        Page::Network => scaled(take(Sample::network), 1e6),
        // A sleeping card lies flat; one that never said how busy it is has no line.
        Page::Card if history.samples.iter().all(|s| s.card.is_none()) => (Vec::new(), 1.0),
        Page::Card => (take(|s| s.card.unwrap_or(0.0)), 100.0),
        Page::Ports => (Vec::new(), 1.0),
    }
}

#[cfg(test)]
mod tests {
    use autark_common::stats::{Battery, Card, Cpu, Memory, Pressure, Snapshot};

    use autark_common::stats::Rate;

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

    fn laptop(cpu: f64, pressure: Pressure, battery: Option<(f64, &str)>) -> Snapshot {
        Snapshot {
            cpu: Cpu {
                total: cpu,
                ..Cpu::default()
            },
            memory: Memory {
                pressure,
                ..Memory::default()
            },
            battery: battery.map(|(percent, status)| Battery {
                percent,
                status: status.into(),
                ..Battery::default()
            }),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_trouble_word_shows_only_past_its_threshold() {
        let words = |snapshot: &Snapshot| Page::ALL.map(|page| trouble(page, snapshot));
        let calm = laptop(84.4, Pressure::Normal, Some((21.0, "Discharging")));
        assert_eq!(words(&calm), [None; 7]);
        let busy = laptop(85.0, Pressure::Tight, Some((20.0, "Discharging")));
        assert_eq!(
            words(&busy),
            [
                Some("Busy"),
                Some("Tight"),
                None,
                Some("Battery low"),
                None,
                None,
                None
            ]
        );
        // On mains a low battery is no trouble.
        let low = laptop(10.0, Pressure::Low, Some((5.0, "Charging")));
        assert_eq!(trouble(Page::Memory, &low), Some("Running low"));
        assert_eq!(trouble(Page::Energy, &low), None);
    }

    #[test]
    fn each_resource_draws_its_own_last_ten_minutes() {
        let mut state = State::default();
        for (read, write) in [(10, 20), (30_000_000, 23_000_000)] {
            state.receive(Event::Snapshot(Box::new(Snapshot {
                cpu: Cpu {
                    total: 92.0,
                    ..Cpu::default()
                },
                memory: Memory {
                    total: 100,
                    used: 85,
                    ..Memory::default()
                },
                disk: Rate { read, write },
                ..Snapshot::default()
            })));
        }
        let history = &state.history;
        assert_eq!(trend(Page::Processor, history), (vec![92.0, 92.0], 100.0));
        assert_eq!(trend(Page::Memory, history), (vec![85.0, 85.0], 100.0));
        // Read and written together, against the next round figure.
        assert_eq!(trend(Page::Disk, history), (vec![30.0, 53e6], 100e6));
        // Nothing moving is a flat line, not a full one.
        assert_eq!(trend(Page::Network, history), (vec![0.0, 0.0], 1e6));
        assert_eq!(trend(Page::Ports, history).0, Vec::<f64>::new());
        assert_eq!(trend(Page::Card, history).0, Vec::<f64>::new());
        // No watts were ever measured here: no line, not one at 0 W.
        assert_eq!(trend(Page::Energy, history).0, Vec::<f64>::new());
    }

    #[test]
    fn the_card_draws_its_use_and_lies_flat_while_it_sleeps() {
        let mut state = State::default();
        for card in [
            Card {
                awake: true,
                busy: Some(72.0),
                ..Card::default()
            },
            Card::default(),
        ] {
            state.receive(Event::Snapshot(Box::new(Snapshot {
                card: Some(card),
                ..Snapshot::default()
            })));
        }
        assert_eq!(trend(Page::Card, &state.history), (vec![72.0, 0.0], 100.0));
    }

    /// The sidebar is 232 wide and stays so with the longest words; narrow, the names are tooltips.
    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn long_trouble_words_fit_and_narrow_names_are_tooltips() {
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let mut state = State::default();
        let mut snapshot = laptop(92.0, Pressure::Low, Some((12.0, "Discharging")));
        snapshot.memory.used = 21_400_000_000;
        state.receive(Event::Snapshot(Box::new(snapshot)));
        let sidebar = Sidebar::new(|_| {});
        let window = gtk::Window::new();
        window.add_css_class("activity");
        autark_common::app::adopt(&window);
        window.set_child(Some(sidebar.widget()));
        window.present();
        sidebar.update(&View::of(&state));
        let wide = sidebar.widget().measure(gtk::Orientation::Horizontal, -1).1;
        assert!(wide <= 232, "{wide}");
        let first = sidebar.widget().first_child().expect("a resource");
        assert_eq!(first.tooltip_text(), None);
        sidebar.update(&View {
            narrow: true,
            ..View::of(&state)
        });
        // As the window sizes it.
        sidebar.widget().set_size_request(96, -1);
        let narrow = sidebar.widget().measure(gtk::Orientation::Horizontal, -1).1;
        assert_eq!(narrow, 96);
        assert_eq!(first.tooltip_text().as_deref(), Some("Processor"));
    }
}

//! Hardware's picture: the laptop seen through, with a part for each kind of thing a person knows, lit when all of
//! that kind is well and marked when something is not; a light crosses it while it is looked through.

use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use autark_common::{motion, theme};
use autark_hw::devices::Class;
use autark_hw::doctor::Finding;
use gtk::cairo;
use gtk::prelude::*;

use crate::ui::{self, live};

/// How high the picture is, and how wide the laptop in it.
const HEIGHT: i32 = 240;
const WIDTH: i32 = 440;
/// How long the light takes to cross.
const SWEEP: f64 = 1.4;
/// The screen: left, top, width, height.
const SCREEN: (f64, f64, f64, f64) = (23.5, 15.5, 396.0, 204.0);
/// A part's width and height, the left and right columns' edges, and the four rows' middles.
const PART: (f64, f64) = (107.5, 30.0);
const COLUMNS: [f64; 2] = [39.5, 295.5];
const ROWS: [f64; 4] = [48.5, 94.5, 140.5, 186.5];
/// Where each row's trace meets the processor.
const MEETS: [f64; 4] = [93.5, 109.5, 125.5, 141.5];
/// The processor: left, top, width, height.
const PROCESSOR: (f64, f64, f64, f64) = (185.5, 81.5, 71.5, 71.5);

/// The parts, the left column's and then the right's.
const PARTS: [(&str, Class); 8] = [
    ("Wi-Fi", Class::Wireless),
    ("Bluetooth", Class::Bluetooth),
    ("Ethernet", Class::Network),
    ("USB", Class::UsbController),
    ("Graphics card", Class::Graphics),
    ("Storage", Class::Storage),
    ("Audio", Class::Audio),
    ("Camera", Class::Camera),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Light {
    /// The laptop has nothing of this kind.
    #[default]
    Absent,
    Fine,
    Trouble,
}

#[derive(Clone, Default)]
pub struct Shown {
    processor: String,
    lights: [Light; 8],
}

impl Shown {
    pub fn of(processor: &str, findings: &[Finding]) -> Shown {
        Shown {
            processor: processor.to_owned(),
            lights: PARTS.map(|(_, class)| {
                let mut kind = findings
                    .iter()
                    .filter(|finding| finding.device.class == class)
                    .peekable();
                if kind.peek().is_none() {
                    Light::Absent
                } else if kind.any(Finding::is_problem) {
                    Light::Trouble
                } else {
                    Light::Fine
                }
            }),
        }
    }
}

#[derive(Default)]
struct Drawn {
    shown: Shown,
    /// How far the light has got, from 0 to 1, while it crosses.
    sweep: Option<f64>,
}

impl Drawn {
    /// Whether the light has yet to reach the part in `column`.
    fn ahead(&self, column: usize) -> bool {
        let middle = COLUMNS[column] + PART.0 / 2.0;
        self.sweep
            .is_some_and(|sweep| SCREEN.0 + SCREEN.2 * sweep < middle)
    }
}

pub struct Picture {
    pub frame: gtk::Overlay,
    pub rescan: gtk::Button,
    area: gtk::DrawingArea,
    names: Vec<gtk::Label>,
    processor: gtk::Label,
    model: gtk::Label,
    count: gtk::Label,
    said: gtk::Label,
    drawn: Rc<RefCell<Drawn>>,
    drive: motion::Drive,
}

impl Picture {
    pub fn new() -> Picture {
        let drawn = Rc::new(RefCell::new(Drawn::default()));
        let area = gtk::DrawingArea::builder()
            .content_width(WIDTH)
            .content_height(HEIGHT - 2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        area.set_draw_func({
            let drawn = drawn.clone();
            move |_, cr, _, _| draw(cr, &drawn.borrow())
        });
        theme::redraw_on_change(&area);
        let words = gtk::Fixed::new();
        words.set_can_target(false);
        let names = PARTS
            .iter()
            .enumerate()
            .map(|(at, (name, _))| {
                let label = gtk::Label::new(Some(name));
                label.add_css_class("hardware-part");
                label.set_xalign(0.0);
                words.put(&label, COLUMNS[at / 4] + 8.0, ROWS[at % 4] - 9.0);
                label
            })
            .collect();
        let processor = gtk::Label::new(None);
        processor.add_css_class("hardware-part");
        processor.set_justify(gtk::Justification::Center);
        processor.set_size_request(PROCESSOR.2 as i32, -1);
        words.put(&processor, PROCESSOR.0, PROCESSOR.1 + 18.0);
        let laptop = gtk::Overlay::new();
        laptop.set_child(Some(&area));
        laptop.add_overlay(&words);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 6);
        side.add_css_class("hardware-words");
        side.set_valign(gtk::Align::Center);
        side.set_hexpand(true);
        side.set_margin_end(10);
        let say = |name: &str, class: &str| {
            let label = gtk::Label::new(None);
            label.set_widget_name(name);
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_max_width_chars(16);
            side.append(&label);
            label
        };
        let model = say("hardware:model", "hardware-model");
        let count = say("hardware:count", "hardware-count");
        let said = say("hardware:summary", "hardware-summary");
        let rescan = ui::button("Rescan", |_| {});
        rescan.set_widget_name("hardware:rescan");
        rescan.set_halign(gtk::Align::Start);
        rescan.set_margin_top(6);
        side.append(&rescan);

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        line.append(&laptop);
        line.append(&side);
        let frame = live::picture(HEIGHT);
        frame.add_overlay(&line);
        Picture {
            frame,
            rescan,
            area,
            names,
            processor,
            model,
            count,
            said,
            drawn,
            drive: motion::Drive::default(),
        }
    }

    /// The light sets off; the parts it has not reached are dim.
    pub fn scanning(&self) {
        self.count.set_label("Scanning…");
        self.said.set_visible(false);
        self.rescan.set_visible(false);
        self.drive.stop();
        if !motion::enabled() || !self.area.is_mapped() {
            return;
        }
        self.drawn.borrow_mut().sweep = Some(0.0);
        light(&self.names, &self.drawn.borrow());
        let (drawn, names, area) = (
            self.drawn.clone(),
            self.names.clone(),
            self.area.downgrade(),
        );
        let began = Cell::new(None);
        self.drive.start(&self.area, move |now| {
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            let passed = (now - first) as f64 / 1e6 / SWEEP;
            drawn.borrow_mut().sweep = (passed < 1.0).then(|| motion::ease(passed));
            light(&names, &drawn.borrow());
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
            passed < 1.0
        });
    }

    pub fn show(&self, shown: Shown, model: &str) {
        self.processor.set_markup(&if shown.processor.is_empty() {
            "Processor".to_owned()
        } else {
            format!(
                "Processor\n<b>{}</b>",
                gtk::glib::markup_escape_text(&shown.processor)
            )
        });
        self.model.set_label(model);
        self.model.set_visible(!model.is_empty());
        self.drawn.borrow_mut().shown = shown;
        light(&self.names, &self.drawn.borrow());
        self.rescan.set_visible(true);
        self.area.queue_draw();
    }

    pub fn count(&self, devices: usize) {
        self.count.set_label(&match devices {
            1 => "1 device".to_owned(),
            count => format!("{count} devices"),
        });
    }

    pub fn summary(&self, text: &str) {
        self.said.set_label(text);
        self.said.set_visible(true);
    }
}

/// The parts' names: bright when the part is there and has been looked at.
fn light(names: &[gtk::Label], drawn: &Drawn) {
    for (at, name) in names.iter().enumerate() {
        let dim = drawn.shown.lights[at] == Light::Absent || drawn.ahead(at / 4);
        name.set_opacity(if dim { 0.4 } else { 1.0 });
    }
}

fn rounded(cr: &cairo::Context, (x, y, width, height): (f64, f64, f64, f64), radius: f64) {
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        FRAC_PI_2,
        TAU / 2.0,
    );
    cr.arc(x + radius, y + radius, radius, TAU / 2.0, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn draw(cr: &cairo::Context, drawn: &Drawn) {
    let look = theme::look();
    let (x, y, width, height) = SCREEN;
    // The lid, the base and the notch that lifts the lid.
    rounded(cr, (x - 8.0, y - 7.0, width + 16.0, height + 6.0), 10.0);
    cr.set_source_rgb(0.09, 0.10, 0.11);
    let _ = cr.fill();
    rounded(cr, (9.0, 219.0, 425.0, 12.0), 6.0);
    cr.set_source_rgb(0.84, 0.85, 0.86);
    let _ = cr.fill();
    rounded(cr, (193.5, 219.0, 56.0, 5.0), 2.0);
    cr.set_source_rgb(0.66, 0.68, 0.69);
    let _ = cr.fill();
    rounded(cr, (x, y, width, height - 7.0), 6.0);
    cr.set_source_rgb(0.085, 0.11, 0.15);
    let _ = cr.fill();

    for at in 0..PARTS.len() {
        let (column, row) = (at / 4, at % 4);
        let state = if drawn.ahead(column) {
            Light::Absent
        } else {
            drawn.shown.lights[at]
        };
        let colour = match state {
            Light::Absent => None,
            Light::Fine => Some(&look.palette.accent),
            Light::Trouble => Some(&look.palette.sys_orange),
        };
        // The trace from the part to the processor, broken where something is wrong.
        let (edge, bend, turn, chip) = if column == 0 {
            (COLUMNS[0] + PART.0, 159.5, 173.5, PROCESSOR.0)
        } else {
            (COLUMNS[1], 283.0, 269.0, PROCESSOR.0 + PROCESSOR.2)
        };
        cr.new_path();
        cr.move_to(edge, ROWS[row]);
        cr.line_to(bend, ROWS[row]);
        cr.line_to(turn, MEETS[row]);
        cr.line_to(chip, MEETS[row]);
        match colour {
            Some(colour) => live::source(cr, colour),
            None => cr.set_source_rgba(1.0, 1.0, 1.0, 0.18),
        }
        cr.set_line_width(1.5);
        if state == Light::Trouble {
            cr.set_dash(&[3.0, 4.0], 0.0);
        }
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        rounded(
            cr,
            (COLUMNS[column], ROWS[row] - PART.1 / 2.0, PART.0, PART.1),
            6.0,
        );
        cr.set_source_rgb(0.145, 0.17, 0.21);
        let _ = cr.fill_preserve();
        match (state, colour) {
            (Light::Trouble, Some(colour)) => live::source(cr, colour),
            _ => cr.set_source_rgba(1.0, 1.0, 1.0, 0.12),
        }
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        cr.new_path();
        cr.arc(COLUMNS[column] + PART.0 - 12.0, ROWS[row], 4.0, 0.0, TAU);
        match colour {
            Some(colour) => live::source(cr, colour),
            None => cr.set_source_rgba(1.0, 1.0, 1.0, 0.2),
        }
        let _ = cr.fill();
    }

    rounded(cr, PROCESSOR, 8.0);
    cr.set_source_rgb(0.145, 0.17, 0.21);
    let _ = cr.fill_preserve();
    live::source(cr, &look.palette.accent);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    if let Some(sweep) = drawn.sweep {
        let at = x + width * sweep;
        let shade = gtk::gdk::RGBA::parse(theme::now(&look.palette.accent))
            .unwrap_or(gtk::gdk::RGBA::WHITE);
        let (red, green, blue) = (
            shade.red().into(),
            shade.green().into(),
            shade.blue().into(),
        );
        let light = cairo::LinearGradient::new(at - 40.0, 0.0, at, 0.0);
        light.add_color_stop_rgba(0.0, red, green, blue, 0.0);
        light.add_color_stop_rgba(1.0, red, green, blue, 0.35);
        let _ = cr.set_source(&light);
        let left = (at - 40.0).max(x);
        cr.rectangle(left, y, at - left, height - 7.0);
        let _ = cr.fill();
        live::source(cr, &look.palette.accent);
        cr.rectangle(at - 1.0, y, 2.0, height - 7.0);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use autark_hw::devices::{Bus, Device};
    use autark_hw::doctor::Status;

    use super::*;

    #[test]
    fn a_part_is_lit_by_how_all_of_its_kind_stand() {
        let finding = |class, status| Finding {
            device: Device {
                path: String::new(),
                bus: Bus::Pci,
                address: String::new(),
                id: String::new(),
                vendor: String::new(),
                model: String::new(),
                class,
                drivers: Vec::new(),
                modaliases: Vec::new(),
            },
            status,
            missing_firmware: Vec::new(),
            unsupported: Vec::new(),
        };
        let shown = Shown::of(
            "",
            &[
                finding(Class::Wireless, Status::Working),
                finding(Class::Graphics, Status::Working),
                finding(Class::Graphics, Status::NoDriver),
            ],
        );
        assert_eq!(shown.lights[0], Light::Fine);
        assert_eq!(shown.lights[4], Light::Trouble);
        assert_eq!(shown.lights[7], Light::Absent);
    }
}

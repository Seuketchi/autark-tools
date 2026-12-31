//! Storage's picture: what is free, the disk in parts, and each part's name and size.

use std::cell::RefCell;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

use autark_common::{motion, theme};
use gtk::cairo;
use gtk::prelude::*;

use crate::ui::live;

/// How high the picture is, and its bar.
const HEIGHT: i32 = 200;
const BAR: i32 = 35;
/// The disk is called nearly full past this share of it.
pub const FULL: f64 = 0.9;
/// How long the parts take to their new sizes, and the light to pass over the bar while it is being worked out.
const CHANGE: f64 = 0.6;
const PASS: f64 = 1.6;

/// The colour of the cache's part, and of everything else; the folders have the ones before.
pub const CACHES: usize = 4;
pub const ELSE: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub bytes: u64,
    pub colour: usize,
}

/// The disk's used bytes in parts: the four largest folders, the cache, and the rest. Empty ones are left out.
/// `folders` come largest first.
pub fn parts(used: u64, folders: &[(String, u64)], caches: u64) -> Vec<Part> {
    let mut parts: Vec<Part> = folders
        .iter()
        .take(CACHES)
        .enumerate()
        .map(|(colour, (name, bytes))| Part {
            name: name.clone(),
            bytes: *bytes,
            colour,
        })
        .collect();
    let part = |name: &str, bytes, colour| Part {
        name: name.to_owned(),
        bytes,
        colour,
    };
    parts.push(part("Caches", caches, CACHES));
    let named = parts
        .iter()
        .fold(0u64, |sum, part| sum.saturating_add(part.bytes));
    parts.push(part("Everything else", used.saturating_sub(named), ELSE));
    parts.retain(|part| part.bytes > 0);
    parts
}

/// Each part's share of the disk. Sizes of files can add up to more than the disk has used (sparse files,
/// compression): the parts then fill what is used and no more.
pub fn shares(parts: &[Part], used: u64, total: u64) -> Vec<f64> {
    let sum: f64 = parts.iter().map(|part| part.bytes as f64).sum();
    let scale = if sum > used as f64 {
        used as f64 / sum
    } else {
        1.0
    };
    parts
        .iter()
        .map(|part| part.bytes as f64 * scale / total.max(1) as f64)
        .collect()
}

/// What the picture is showing, and where it is coming from.
#[derive(Default)]
struct Drawn {
    /// Bytes used, in all, and free to write to.
    space: (u64, u64, u64),
    /// `None` while the home folder is being looked at.
    parts: Option<Vec<Part>>,
    /// The space and parts before the last change, and how far it has got.
    from: Option<((u64, u64, u64), Vec<Part>)>,
    progress: f64,
    /// Where the light over the bar is, from 0 to 1.
    pass: f64,
}

impl Drawn {
    /// The space and parts as they are on the way from the old ones to the new.
    fn now(&self) -> ((u64, u64, u64), Vec<Part>) {
        let parts = self.parts.clone().unwrap_or_default();
        let Some((space, from)) = &self.from else {
            return (self.space, parts);
        };
        let t = motion::ease(self.progress);
        let mix = |a: u64, b: u64| (a as f64 + (b as f64 - a as f64) * t) as u64;
        // Matched by colour: a folder that changed places keeps its colour's place.
        let mixed = (0..=ELSE)
            .filter_map(|colour| {
                let old = from.iter().find(|part| part.colour == colour);
                let new = parts.iter().find(|part| part.colour == colour);
                let name = new.or(old)?.name.clone();
                Some(Part {
                    name,
                    bytes: mix(
                        old.map_or(0, |part| part.bytes),
                        new.map_or(0, |part| part.bytes),
                    ),
                    colour,
                })
            })
            .collect();
        (
            (
                mix(space.0, self.space.0),
                mix(space.1, self.space.1),
                mix(space.2, self.space.2),
            ),
            mixed,
        )
    }
}

pub struct Picture {
    pub frame: gtk::Overlay,
    free: gtk::Label,
    used: gtk::Label,
    bar: gtk::DrawingArea,
    legend: gtk::Box,
    looking: gtk::Label,
    drawn: Rc<RefCell<Drawn>>,
    drive: motion::Drive,
}

impl Picture {
    pub fn new(space: (u64, u64, u64)) -> Rc<Picture> {
        let drawn = Rc::new(RefCell::new(Drawn {
            space,
            ..Drawn::default()
        }));
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.add_css_class("storage-words");
        words.set_valign(gtk::Align::Center);
        words.set_margin_start(12);
        words.set_margin_end(12);
        let say = |name: &str, class: &str| {
            let label = gtk::Label::new(None);
            label.set_widget_name(name);
            label.add_css_class(class);
            label.set_xalign(0.0);
            words.append(&label);
            label
        };
        let free = say("storage:free", "storage-free");
        let used = say("storage:used", "storage-used");
        let bar = gtk::DrawingArea::builder()
            .content_height(BAR)
            .hexpand(true)
            .margin_top(14)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        bar.set_draw_func({
            let drawn = drawn.clone();
            move |_, cr, width, height| draw(cr, &drawn.borrow(), width.into(), height.into())
        });
        theme::redraw_on_change(&bar);
        words.append(&bar);
        let legend = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        legend.set_margin_top(14);
        words.append(&legend);
        let looking = gtk::Label::new(Some("Looking at your home folder…"));
        looking.add_css_class("storage-used");
        looking.set_xalign(0.0);
        looking.set_margin_top(14);
        words.append(&looking);
        let frame = live::picture(HEIGHT);
        frame.add_overlay(&words);

        let picture = Rc::new(Picture {
            frame,
            free,
            used,
            bar,
            legend,
            looking,
            drawn,
            drive: motion::Drive::default(),
        });
        picture.say(space);
        // The light passes while there is nothing to show yet.
        let drawn = picture.drawn.clone();
        live::animate(&picture.bar, move |seconds| {
            let mut drawn = drawn.borrow_mut();
            drawn.pass = (seconds / PASS).fract();
            drawn.parts.is_none()
        });
        picture
    }

    /// The disk and its parts as now measured. A change from what was shown moves there, while shown and with motion on.
    pub fn show(self: &Rc<Self>, space: (u64, u64, u64), parts: Vec<Part>) {
        let before = {
            let drawn = self.drawn.borrow();
            drawn.parts.is_some().then(|| drawn.now())
        };
        let moves = before
            .as_ref()
            .is_some_and(|before| before.0 != space || before.1 != parts)
            && motion::enabled()
            && self.bar.is_mapped();
        {
            let mut drawn = self.drawn.borrow_mut();
            drawn.space = space;
            drawn.parts = Some(parts);
            drawn.from = before.filter(|_| moves);
            drawn.progress = 0.0;
        }
        self.looking.set_visible(false);
        self.name_parts();
        self.drive.stop();
        if !moves {
            self.say(space);
            self.bar.queue_draw();
            return;
        }
        let weak = Rc::downgrade(self);
        let began = std::cell::Cell::new(None);
        self.drive.start(&self.bar, move |now| {
            let Some(picture) = weak.upgrade() else {
                return false;
            };
            let first = began.get().unwrap_or(now);
            began.set(Some(first));
            let progress = ((now - first) as f64 / 1e6 / CHANGE).min(1.0);
            let space = {
                let mut drawn = picture.drawn.borrow_mut();
                drawn.progress = progress;
                if progress >= 1.0 {
                    drawn.from = None;
                }
                drawn.now().0
            };
            picture.say(space);
            picture.bar.queue_draw();
            progress < 1.0
        });
    }

    /// The figures: what is free, and what is used of the disk.
    fn say(&self, (used, total, free): (u64, u64, u64)) {
        self.free.set_label(&format!("{} free", super::size(free)));
        self.used.set_label(&format!(
            "{} used of {}",
            super::size(used),
            super::size(total)
        ));
        if total > 0 && used as f64 / total as f64 > FULL {
            self.free.add_css_class("full");
        } else {
            self.free.remove_css_class("full");
        }
    }

    /// Under the bar, each part's colour, name and size.
    fn name_parts(&self) {
        while let Some(child) = self.legend.first_child() {
            self.legend.remove(&child);
        }
        for part in self.drawn.borrow().parts.iter().flatten() {
            let key = gtk::Box::new(gtk::Orientation::Horizontal, 7);
            key.set_widget_name(&format!("storage:part:{}", part.name));
            key.set_hexpand(true);
            let colour = part.colour;
            let dot = gtk::DrawingArea::builder()
                .content_width(8)
                .content_height(8)
                .valign(gtk::Align::Start)
                .margin_top(5)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            dot.set_draw_func(move |_, cr, _, _| {
                live::disc(cr, 4.0, 4.0, 4.0, paint(&theme::look().palette, colour));
            });
            theme::redraw_on_change(&dot);
            key.append(&dot);
            let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
            for (text, class) in [
                (part.name.clone(), "storage-part"),
                (super::size(part.bytes), "storage-bytes"),
            ] {
                let label = gtk::Label::new(Some(&text));
                label.add_css_class(class);
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                label.set_max_width_chars(16);
                words.append(&label);
            }
            key.append(&words);
            self.legend.append(&key);
        }
    }
}

fn paint(palette: &theme::Palette, colour: usize) -> &str {
    match colour {
        0 => &palette.sys_indigo,
        1 => &palette.sys_blue,
        2 => &palette.sys_cyan,
        3 => &palette.sys_orange,
        CACHES => &palette.sys_pink,
        _ => &palette.sys_gray,
    }
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0);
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

fn draw(cr: &cairo::Context, drawn: &Drawn, width: f64, height: f64) {
    let look = theme::look();
    rounded(cr, 0.5, 0.5, width - 1.0, height - 1.0, 9.0);
    live::source(cr, &look.palette.surface);
    let _ = cr.fill_preserve();
    live::source(cr, &look.palette.text2);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    let (inner, top, high) = (width - 8.0, 4.0, height - 8.0);
    let ((used, total, _), parts) = drawn.now();
    if drawn.parts.is_none() {
        let filled = inner * used as f64 / total.max(1) as f64;
        rounded(cr, 4.0, top, filled, high, 5.0);
        live::source(cr, &look.palette.track);
        let _ = cr.fill_preserve();
        // The light, a quarter of the piece wide, from before its start to past its end.
        let _ = cr.save();
        cr.clip();
        let light = filled / 4.0;
        let at = 4.0 - light + (filled + light) * drawn.pass;
        let shine = cairo::LinearGradient::new(at, 0.0, at + light, 0.0);
        shine.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.0);
        shine.add_color_stop_rgba(0.5, 1.0, 1.0, 1.0, if look.dark { 0.15 } else { 0.7 });
        shine.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
        let _ = cr.set_source(&shine);
        let _ = cr.paint();
        let _ = cr.restore();
        return;
    }
    let mut at = 4.0;
    for (part, share) in parts.iter().zip(shares(&parts, used, total)) {
        let wide = inner * share;
        if wide >= 1.0 {
            rounded(cr, at, top, (wide - 2.0).max(1.0), high, 5.0);
            live::source(cr, paint(&look.palette, part.colour));
            let _ = cr.fill();
        }
        at += wide;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(list: &[(&str, u64)]) -> Vec<(String, u64)> {
        list.iter()
            .map(|(name, bytes)| ((*name).to_owned(), *bytes))
            .collect()
    }

    fn said(parts: &[Part]) -> Vec<(&str, u64, usize)> {
        parts
            .iter()
            .map(|part| (part.name.as_str(), part.bytes, part.colour))
            .collect()
    }

    #[test]
    fn the_parts_are_the_largest_folders_the_cache_and_the_rest() {
        let top = folders(&[
            ("Videos", 96),
            ("Projects", 48),
            ("Pictures", 31),
            ("Downloads", 14),
            ("Music", 3),
        ]);
        assert_eq!(
            said(&parts(212, &top, 6)),
            [
                ("Videos", 96, 0),
                ("Projects", 48, 1),
                ("Pictures", 31, 2),
                ("Downloads", 14, 3),
                ("Caches", 6, CACHES),
                ("Everything else", 17, ELSE),
            ]
        );
        // Nothing of a kind, no part of it.
        assert_eq!(
            said(&parts(96, &folders(&[("Videos", 96), ("Music", 0)]), 0)),
            [("Videos", 96, 0)]
        );
    }

    #[test]
    fn the_parts_never_fill_more_than_the_disk_has_used() {
        let two = parts(120, &folders(&[("Videos", 80), ("Music", 40)]), 0);
        assert_eq!(shares(&two, 120, 240), [1.0 / 3.0, 1.0 / 6.0]);
        assert_eq!(shares(&two, 60, 120), [1.0 / 3.0, 1.0 / 6.0]);
    }
}

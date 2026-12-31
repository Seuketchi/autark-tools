//! The picture Notifications opens on: a desktop with banners arriving, or Focus with them gathered into a pile.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::motion;
use autark_common::theme::{self, Palette};
use gtk::cairo::Context;
use gtk::prelude::*;

use crate::ui;
use crate::ui::live;

const WIDTH: f64 = 270.0;
const HEIGHT: i32 = 52;
const SHADOW: f64 = 16.0;
/// The first banner's top, and from one banner to the next.
const TOP: f64 = 28.0;
const APART: f64 = 62.0;

/// The most banners the picture has room for.
pub const MOST: usize = 3;

/// Where one of the picture's banners is, from the newest (0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Card {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub opacity: f64,
    /// The words and the icon on it; the ones behind in the pile are blank.
    pub content: f64,
}

fn between(from: f64, to: f64, part: f64) -> f64 {
    from + (to - from) * part
}

/// Banner `index` of `count` allowed: `arrival` through the newest one coming in, `focus` through gathering into
/// the pile.
pub fn card(index: usize, count: usize, arrival: f64, focus: f64) -> Card {
    let slot = |index: usize| TOP + APART * index as f64;
    let (x, y, opacity) = if index == 0 {
        (20.0 * (1.0 - arrival), slot(0), arrival)
    } else if index < count {
        (0.0, between(slot(index - 1), slot(index), arrival), 1.0)
    } else if index == count {
        // The one too many slides down and goes.
        (0.0, slot(count - 1) + 12.0 * arrival, 1.0 - arrival)
    } else {
        (0.0, slot(index), 0.0)
    };
    let (pile_y, pile_width, pile_opacity, pile_content) = match index {
        0 => (48.0, WIDTH, 1.0, 1.0),
        1 => (56.0, 246.0, 0.6, 0.0),
        2 => (63.0, 222.0, 0.35, 0.0),
        _ => (63.0, 222.0, 0.0, 0.0),
    };
    Card {
        x: between(x, (WIDTH - pile_width) / 2.0, focus),
        y: between(y, pile_y, focus),
        width: between(WIDTH, pile_width, focus),
        opacity: between(opacity, pile_opacity, focus),
        content: between(1.0, pile_content, focus),
    }
}

/// An example banner: its app, its words and how long ago, with the sign and colour of the app's icon.
struct Example {
    app: &'static str,
    words: &'static str,
    ago: &'static str,
    sign: &'static str,
    colour: fn(&Palette) -> &str,
}

/// Newest first; the last is the one a new arrival pushes out.
const EXAMPLES: [Example; MOST + 1] = [
    Example {
        app: "Viber",
        words: "New message",
        ago: "now",
        sign: "M4 5h16v11H9l-5 4z",
        colour: |p| &p.sys_purple,
    },
    Example {
        app: "Files",
        words: "Copied 24 items",
        ago: "1 min",
        sign: "M3 6h6l2 2h10v11H3z",
        colour: |p| &p.sys_green,
    },
    Example {
        app: "Notes",
        words: "Reminder: water the plants",
        ago: "3 min",
        sign: "M6 3h12v18H6zM9 8h6M9 12h6M9 16h3",
        colour: |p| &p.sys_orange,
    },
    Example {
        app: "Web",
        words: "Download finished",
        ago: "5 min",
        sign: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
        colour: |p| &p.sys_blue,
    },
];

const MOON: &str = "M20 14.5A8.5 8.5 0 1 1 9.5 4a7 7 0 0 0 10.5 10.5z";

#[derive(Clone, Copy)]
struct State {
    count: usize,
    focus: bool,
    running: bool,
    arrival: f64,
    gathered: f64,
}

pub struct Picture {
    pub frame: gtk::Overlay,
    desk: gtk::DrawingArea,
    stack: gtk::Fixed,
    /// Each banner and what is on it.
    cards: Vec<(gtk::Box, gtk::Box)>,
    moon: gtk::Box,
    waiting: gtk::Label,
    state: Cell<State>,
    /// How far the desk's window has faded, for its draw.
    faded: Rc<RefCell<f64>>,
    arriving: motion::Drive,
    gathering: motion::Drive,
}

fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_xalign(0.0);
    label
}

fn banner(example: &Example) -> (gtk::Box, gtk::Box) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_hexpand(true);
    content.append(&ui::tile(28, example.colour, example.sign));
    let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    text.append(&words(example.app, "mini-banner-app"));
    text.append(&words(example.words, "mini-banner-words"));
    content.append(&text);
    content.append(&words(example.ago, "mini-banner-ago"));
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    card.add_css_class("mini-banner");
    card.append(&content);
    (card, content)
}

fn rounded(cr: &Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    cr.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    cr.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    cr.close_path();
}

/// A filled rounded rectangle in a `#RRGGBB` token at `alpha`.
fn block(cr: &Context, (x, y, width, height): (f64, f64, f64, f64), colour: &str, alpha: f64) {
    theme::set_source(cr, colour, alpha);
    rounded(cr, x, y, width, height, (height / 2.0).min(3.0));
    let _ = cr.fill();
}

/// The bar along the top, and the window under it, `faded` gone.
fn desk(cr: &Context, width: f64, faded: f64) {
    let look = theme::look();
    let p = &look.palette;
    theme::set_source(cr, &p.surface, 0.55);
    cr.rectangle(0.0, 0.0, width, 16.0);
    let _ = cr.fill();
    live::disc(cr, 19.0, 8.0, 3.0, &p.accent);
    theme::set_source(cr, "#000000", 1.0);
    rounded(cr, width / 2.0 - 32.0, 3.0, 64.0, 10.0, 5.0);
    let _ = cr.fill();
    for (from_right, long) in [(75.0, 14.0), (49.0, 36.0)] {
        block(cr, (width - from_right, 6.0, long, 4.0), &p.text, 0.7);
    }
    let alpha = 1.0 - faded;
    if alpha <= 0.0 {
        return;
    }
    cr.push_group();
    live::source(cr, &p.surface);
    rounded(cr, 36.0, 40.0, 250.0, 152.0, 8.0);
    let _ = cr.fill();
    live::source(cr, &p.control);
    rounded(cr, 44.0, 48.0, 62.0, 136.0, 6.0);
    let _ = cr.fill();
    for (at, colour) in [&p.sys_red, &p.sys_yellow, &p.sys_green]
        .into_iter()
        .enumerate()
    {
        live::disc(cr, 54.0 + 9.0 * at as f64, 57.0, 2.5, colour);
    }
    block(cr, (48.0, 68.0, 54.0, 10.0), &p.accent, 1.0);
    for (y, long) in [(86.0, 32.0), (98.0, 26.0), (110.0, 36.0)] {
        block(cr, (52.0, y, long, 4.0), &p.text, 0.35);
    }
    block(cr, (118.0, 60.0, 70.0, 6.0), &p.text, 0.75);
    for (at, long) in [143.0, 125.0, 137.0, 94.0, 116.0].into_iter().enumerate() {
        block(
            cr,
            (118.0, 83.0 + 14.0 * at as f64, long, 4.0),
            &p.text,
            0.3,
        );
    }
    let _ = cr.pop_group_to_source();
    let _ = cr.paint_with_alpha(alpha);
}

/// Runs `set` from 0 to 1 over `ms`, eased; at once when there is no motion to show.
fn play(
    drive: &motion::Drive,
    widget: &impl IsA<gtk::Widget>,
    ms: f64,
    set: impl Fn(f64) + 'static,
) {
    drive.stop();
    let widget = widget.upcast_ref::<gtk::Widget>();
    if !motion::enabled() || !widget.is_mapped() {
        set(1.0);
        return;
    }
    set(0.0);
    let began = Cell::new(None);
    drive.start(widget, move |now| {
        let first = began.get().unwrap_or(now);
        began.set(Some(first));
        let part = ((now - first) as f64 / 1000.0 / ms).min(1.0);
        set(1.0 - (1.0 - part).powi(3));
        part < 1.0
    });
}

impl Picture {
    pub fn new() -> Rc<Self> {
        let frame = live::picture(live::SCENE);
        let faded = Rc::new(RefCell::new(0.0));
        let area = gtk::DrawingArea::new();
        area.set_draw_func({
            let faded = faded.clone();
            move |_, cr, width, _| desk(cr, width.into(), *faded.borrow())
        });
        theme::redraw_on_change(&area);
        frame.add_overlay(&area);

        let stack = gtk::Fixed::new();
        // Room at the left for the shadows of the banners.
        stack.set_size_request(293 + SHADOW as i32, live::SCENE);
        stack.set_halign(gtk::Align::End);
        stack.set_can_target(false);
        let mut cards: Vec<_> = EXAMPLES.iter().map(banner).collect();
        // The newest lies on top.
        for (card, _) in cards.iter().rev() {
            stack.put(card, 0.0, 0.0);
        }
        cards.shrink_to_fit();
        frame.add_overlay(&stack);

        let moon = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        moon.set_halign(gtk::Align::Start);
        moon.set_valign(gtk::Align::Start);
        moon.set_margin_start(32);
        let disc = gtk::DrawingArea::builder()
            .content_width(64)
            .content_height(64)
            .build();
        disc.set_draw_func(|_, cr, _, _| {
            let look = theme::look();
            live::disc(cr, 32.0, 32.0, 32.0, &look.palette.accent);
            cr.translate(18.0, 18.0);
            theme::set_source(cr, &look.palette.on_accent, 1.0);
            crate::icon::stroke(cr, MOON, 28.0);
        });
        theme::redraw_on_change(&disc);
        moon.append(&disc);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
        text.set_valign(gtk::Align::Center);
        text.append(&words("Focus", "focus-name"));
        let waiting = words("", "focus-said");
        text.append(&waiting);
        moon.append(&text);
        frame.add_overlay(&moon);

        let picture = Rc::new(Self {
            frame,
            desk: area,
            stack,
            cards,
            moon,
            waiting,
            state: Cell::new(State {
                count: MOST,
                focus: false,
                running: false,
                arrival: 1.0,
                gathered: 0.0,
            }),
            faded,
            arriving: motion::Drive::default(),
            gathering: motion::Drive::default(),
        });
        picture.lay();
        picture
    }

    /// Puts everything where the state has it.
    fn lay(&self) {
        let state = self.state.get();
        for (index, (card, content)) in self.cards.iter().enumerate() {
            let at = self::card(index, state.count, state.arrival, state.gathered);
            let opacity = if state.running { at.opacity } else { 0.0 };
            card.set_visible(opacity > 0.01);
            card.set_opacity(opacity);
            content.set_visible(at.content > 0.01);
            content.set_opacity(at.content);
            card.set_size_request(at.width.round() as i32, HEIGHT);
            self.stack.move_(card, SHADOW + at.x, at.y);
        }
        let gathered = if state.running { state.gathered } else { 0.0 };
        self.moon.set_visible(gathered > 0.01);
        self.moon.set_opacity(gathered);
        self.moon
            .set_margin_top(58 + (8.0 * (1.0 - gathered)).round() as i32);
        self.faded.replace(gathered);
        self.desk.queue_draw();
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.get();
        change(&mut state);
        self.state.set(state);
        self.lay();
    }

    /// Shows what the daemon said: `None` when it isn't running, else whether Focus is on and how many wait.
    pub fn heard(self: &Rc<Self>, daemon: Option<(bool, usize)>) {
        let before = self.state.get();
        let Some((focus, waiting)) = daemon else {
            self.change(|state| (state.running, state.focus, state.gathered) = (false, false, 0.0));
            return;
        };
        self.waiting.set_label(&match waiting {
            0 => "Nothing waiting".to_owned(),
            count => format!("{count} waiting in the centre"),
        });
        self.change(|state| (state.running, state.focus) = (true, focus));
        if !before.running {
            // The first word from it: nothing to move from.
            self.change(|state| state.gathered = f64::from(u8::from(focus)));
        } else if before.focus != focus {
            let picture = Rc::downgrade(self);
            play(&self.gathering, &self.frame, 300.0, move |part| {
                if let Some(picture) = picture.upgrade() {
                    let gathered = if focus { part } else { 1.0 - part };
                    picture.change(|state| state.gathered = gathered);
                }
            });
        }
    }

    /// Allows `count` banners at once, and shows one arriving.
    pub fn arrive(self: &Rc<Self>, count: usize) {
        self.change(|state| state.count = count.clamp(1, MOST));
        let picture = Rc::downgrade(self);
        play(&self.arriving, &self.frame, 200.0, move |part| {
            if let Some(picture) = picture.upgrade() {
                picture.change(|state| state.arrival = part);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(index: usize, count: usize, arrival: f64, focus: f64) -> (f64, f64, f64) {
        let card = card(index, count, arrival, focus);
        (card.x, card.y, card.opacity)
    }

    #[test]
    fn a_banner_comes_in_from_the_right_and_the_rest_make_room() {
        // Before it: the newest is still to come, and the oldest of three is in the last place.
        assert_eq!(shown(0, 3, 0.0, 0.0), (20.0, 28.0, 0.0));
        assert_eq!(shown(1, 3, 0.0, 0.0), (0.0, 28.0, 1.0));
        assert_eq!(shown(3, 3, 0.0, 0.0), (0.0, 152.0, 1.0));
        // After it: three stand, and the oldest has slid down and gone.
        assert_eq!(shown(0, 3, 1.0, 0.0), (0.0, 28.0, 1.0));
        assert_eq!(shown(2, 3, 1.0, 0.0), (0.0, 152.0, 1.0));
        assert_eq!(shown(3, 3, 1.0, 0.0), (0.0, 164.0, 0.0));
        // More than allowed do not stand.
        assert_eq!(card(1, 1, 1.0, 0.0).opacity, 0.0);
    }

    #[test]
    fn under_focus_they_gather_behind_the_newest() {
        for (index, y, width, content) in [
            (0, 48.0, 270.0, 1.0),
            (1, 56.0, 246.0, 0.0),
            (2, 63.0, 222.0, 0.0),
        ] {
            let card = card(index, 3, 1.0, 1.0);
            assert_eq!(
                (card.y, card.width, card.content),
                (y, width, content),
                "{index}"
            );
            assert_eq!(card.x, (270.0 - width) / 2.0, "centred behind");
        }
        assert_eq!(card(3, 3, 1.0, 1.0).opacity, 0.0);
    }
}

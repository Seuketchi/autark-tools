//! You in the middle and your accounts round you, each on its line: whole while it is signed in, dotted while the
//! browser is open, broken when the sign-in ran out or failed, faint while the keyring is locked.

use std::cell::RefCell;
use std::rc::Rc;

use autark_accounts::model::Account;
use autark_common::{motion, theme};
use gtk::cairo;
use gtk::prelude::*;

use super::super::users::{self, Laptop};
use crate::ui;

/// The places round you, from the picture's middle line and its top; accounts take them in this order.
const PLACES: [(f64, f64); 4] = [
    (-218.0, 51.5),
    (-118.0, 131.5),
    (118.0, 131.5),
    (218.0, 51.5),
];
/// Where the light rests on each place's line, from the account towards you.
const REST: [f64; 4] = [0.38, 0.82, 0.68, 0.4];
const YOU: (f64, f64) = (0.0, 83.5);
const HEIGHT: i32 = 200;
/// Out and back, while you sign in.
const TRAVEL: f64 = 1.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Joined,
    Waiting,
    Ran,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Node {
    pub label: String,
    pub manor: bool,
    pub state: State,
}

/// What is round you: the accounts, then what is being added or wasn't. Past four, the last place says how many more.
pub(super) fn nodes(
    accounts: &[Account],
    waiting: &[(&str, &str)],
    failed: Option<(&str, &str)>,
) -> Vec<Node> {
    let asked = |provider: &str| waiting.iter().any(|(one, _)| *one == provider);
    let mut nodes: Vec<Node> = accounts
        .iter()
        .map(|account| Node {
            label: super::provider_name(account).to_owned(),
            manor: account.is_manor(),
            state: match account.sign_in_expired {
                true if asked(&account.provider) => State::Waiting,
                true => State::Ran,
                false => State::Joined,
            },
        })
        .collect();
    let renewing = |provider: &str| {
        accounts
            .iter()
            .any(|account| account.sign_in_expired && account.provider == provider)
    };
    let coming = waiting
        .iter()
        .filter(|(provider, _)| !renewing(provider))
        .map(|&(_, label)| (label, State::Waiting));
    let not = failed
        .filter(|(provider, _)| !asked(provider) && !renewing(provider))
        .map(|(_, label)| (label, State::Failed));
    nodes.extend(coming.chain(not).map(|(label, state)| Node {
        label: label.to_owned(),
        manor: false,
        state,
    }));
    if nodes.len() > PLACES.len() {
        let more = nodes.len() - (PLACES.len() - 1);
        nodes.truncate(PLACES.len() - 1);
        nodes.push(Node {
            label: format!("{more} more"),
            manor: false,
            state: State::Joined,
        });
    }
    nodes
}

#[derive(Default)]
struct Shown {
    nodes: Vec<Node>,
    locked: bool,
    /// How long the light has travelled.
    seconds: Option<f64>,
}

pub(super) struct Picture {
    pub frame: gtk::Overlay,
    canvas: gtk::DrawingArea,
    shown: Rc<RefCell<Shown>>,
    drive: motion::Drive,
    words: RefCell<Vec<gtk::Label>>,
    /// The lock on your sign, over it.
    lock: gtk::DrawingArea,
}

impl Picture {
    pub fn new() -> Self {
        let frame = ui::live::picture(HEIGHT);
        let shown = Rc::new(RefCell::new(Shown::default()));
        let canvas = gtk::DrawingArea::new();
        canvas.set_draw_func({
            let shown = shown.clone();
            move |_, cr, width, _| draw(cr, f64::from(width) / 2.0, &shown.borrow())
        });
        theme::redraw_on_change(&canvas);
        frame.add_overlay(&canvas);
        let laptop = Laptop::read();
        let (initials, name) = laptop.find(&laptop.me).map_or_else(
            || (String::new(), "You".to_owned()),
            |you| (you.initials(), you.called().to_owned()),
        );
        let you = users::avatar(&initials, "me", "large");
        place(&you, 0.0, YOU.1 - 40.0);
        frame.add_overlay(&you);
        let name = word(&name);
        name.add_css_class("you");
        place(&name, 0.0, YOU.1 + 47.0);
        frame.add_overlay(&name);

        let lock = lock();
        place(&lock, 32.0, YOU.1 + 16.0);
        lock.set_visible(false);
        frame.add_overlay(&lock);

        let drive = motion::Drive::default();
        canvas.connect_map({
            let (shown, drive) = (shown.clone(), drive.clone());
            move |canvas| travel(canvas, &shown, &drive)
        });
        canvas.connect_unmap({
            let drive = drive.clone();
            move |_| drive.stop()
        });
        Self {
            frame,
            canvas,
            shown,
            drive,
            words: RefCell::default(),
            lock,
        }
    }

    pub fn show(&self, nodes: Vec<Node>, locked: bool) {
        for old in self.words.take() {
            self.frame.remove_overlay(&old);
        }
        let words: Vec<gtk::Label> = nodes
            .iter()
            .zip(PLACES)
            .map(|(node, (x, y))| {
                let label = word(&node.label);
                if locked {
                    label.add_css_class("faint");
                }
                place(&label, x, y + 27.0);
                self.frame.add_overlay(&label);
                label
            })
            .collect();
        self.words.replace(words);
        self.lock.set_visible(locked);
        {
            let mut shown = self.shown.borrow_mut();
            shown.nodes = nodes;
            shown.locked = locked;
            shown.seconds = None;
        }
        self.drive.stop();
        if self.canvas.is_mapped() {
            travel(&self.canvas, &self.shown, &self.drive);
        }
        self.canvas.queue_draw();
    }
}

/// A few words on a bubble, so they read over any wallpaper.
fn word(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("picture-word");
    label
}

/// Puts `widget`'s middle `x` from the picture's middle line, its top at `y`.
fn place(widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
    widget.set_halign(gtk::Align::Center);
    widget.set_valign(gtk::Align::Start);
    widget.set_margin_top(y as i32);
    // A centred widget moves by half of its margin.
    if x < 0.0 {
        widget.set_margin_end((-2.0 * x) as i32);
    } else {
        widget.set_margin_start((2.0 * x) as i32);
    }
}

/// Runs the light while a sign-in is waited for, unless motion is off.
fn travel(canvas: &gtk::DrawingArea, shown: &Rc<RefCell<Shown>>, drive: &motion::Drive) {
    let waiting = shown
        .borrow()
        .nodes
        .iter()
        .any(|node| node.state == State::Waiting);
    if !waiting || !motion::enabled() {
        return;
    }
    let (shown, weak, mut began) = (shown.clone(), canvas.downgrade(), None);
    drive.start(canvas, move |now| {
        if !motion::enabled() {
            return false;
        }
        let first = *began.get_or_insert(now);
        shown.borrow_mut().seconds = Some((now - first) as f64 / 1e6);
        if let Some(canvas) = weak.upgrade() {
            canvas.queue_draw();
        }
        true
    });
}

fn draw(cr: &cairo::Context, middle: f64, shown: &Shown) {
    let look = theme::look();
    let palette = &look.palette;
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let you = (middle, YOU.1);
    for (at, (x, y)) in PLACES.into_iter().enumerate() {
        let (x, y) = (middle + x, y);
        let Some(node) = shown.nodes.get(at) else {
            free(cr, x, y);
            continue;
        };
        let length = (you.0 - x).hypot(you.1 - y);
        let (dx, dy) = ((you.0 - x) / length, (you.1 - y) / length);
        let from = (x + dx * 24.0, y + dy * 24.0);
        let to = (you.0 - dx * 40.0, you.1 - dy * 40.0);
        // A point of the line, from the account (0) towards you (1).
        let along = |part: f64| {
            (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            )
        };
        let line = |from: (f64, f64), colour: &str, alpha: f64| {
            cr.new_path();
            cr.move_to(from.0, from.1);
            cr.line_to(to.0, to.1);
            theme::set_source(cr, colour, alpha);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        };
        let light = |(x, y): (f64, f64), colour: &str| {
            for (radius, alpha) in [(9.0, 0.2), (4.0, 1.0)] {
                cr.new_path();
                cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
                theme::set_source(cr, colour, alpha);
                let _ = cr.fill();
            }
        };
        if shown.locked {
            cr.set_dash(&[0.1, 8.0], 0.0);
            line(from, &palette.text2, 0.5);
            cr.set_dash(&[], 0.0);
        } else {
            match node.state {
                State::Joined => {
                    line(from, &palette.accent, 1.0);
                    light(along(REST[at]), &palette.accent);
                }
                State::Waiting => {
                    cr.set_dash(&[0.1, 8.0], 0.0);
                    line(from, &palette.accent, 1.0);
                    cr.set_dash(&[], 0.0);
                    let part = shown.seconds.map_or(0.5, |seconds| {
                        let turn = (seconds / TRAVEL).fract();
                        let there = 1.0 - (2.0 * turn - 1.0).abs();
                        there * there * (3.0 - 2.0 * there)
                    });
                    light(along(part), &palette.accent);
                }
                State::Ran | State::Failed => {
                    line(along(0.42), &palette.danger, 1.0);
                    light(along(0.42), &palette.danger);
                }
            }
        }
        ui::live::bubble(cr, x, y, 24.0);
        let broken = matches!(node.state, State::Ran | State::Failed);
        let colour = if broken && !shown.locked {
            &palette.danger
        } else {
            &palette.text
        };
        theme::set_source(cr, colour, if shown.locked { 0.45 } else { 1.0 });
        cr.set_line_width(2.0);
        if node.manor {
            house(cr, x, y);
        } else {
            envelope(cr, x, y);
        }
        let _ = cr.stroke();
        if node.state == State::Ran && !shown.locked {
            badge(cr, x + 17.0, y + 17.0);
        }
    }
}

fn lock() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(28, 28);
    area.set_draw_func(|_, cr, _, _| {
        let (x, y) = (14.0, 14.0);
        ui::live::bubble(cr, x, y, 14.0);
        theme::set_source(cr, &theme::look().palette.text, 1.0);
        cr.set_line_width(1.6);
        cr.new_path();
        cr.rectangle(x - 6.0, y - 1.0, 12.0, 8.0);
        cr.new_sub_path();
        cr.arc(x, y - 4.0, 3.5, std::f64::consts::PI, 0.0);
        cr.line_to(x + 3.5, y - 1.0);
        cr.move_to(x - 3.5, y - 4.0);
        cr.line_to(x - 3.5, y - 1.0);
        let _ = cr.stroke();
    });
    theme::redraw_on_change(&area);
    area
}

/// The red warning triangle of a notice about something that failed.
pub(super) fn alarm() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(20, 20);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(|_, cr, _, _| {
        theme::set_source(cr, &theme::look().palette.danger, 1.0);
        cr.set_line_width(1.6);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.move_to(10.0, 3.0);
        cr.line_to(18.0, 17.0);
        cr.line_to(2.0, 17.0);
        cr.close_path();
        cr.move_to(10.0, 8.5);
        cr.line_to(10.0, 11.5);
        cr.move_to(10.0, 14.2);
        cr.line_to(10.0, 14.3);
        let _ = cr.stroke();
    });
    theme::redraw_on_change(&area);
    area
}

/// A place nothing has taken: a dashed ring and a plus.
fn free(cr: &cairo::Context, x: f64, y: f64) {
    let look = theme::look();
    theme::set_source(cr, &look.palette.text2, 1.0);
    cr.set_line_width(1.5);
    cr.set_dash(&[6.0, 5.0], 0.0);
    cr.new_path();
    cr.arc(x, y, 23.5, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    cr.move_to(x - 5.0, y);
    cr.line_to(x + 5.0, y);
    cr.move_to(x, y - 5.0);
    cr.line_to(x, y + 5.0);
    let _ = cr.stroke();
}

fn envelope(cr: &cairo::Context, x: f64, y: f64) {
    cr.new_path();
    cr.rectangle(x - 10.0, y - 7.5, 20.0, 15.0);
    cr.move_to(x - 10.0, y - 5.0);
    cr.line_to(x, y + 2.0);
    cr.line_to(x + 10.0, y - 5.0);
}

fn house(cr: &cairo::Context, x: f64, y: f64) {
    cr.new_path();
    cr.move_to(x - 9.0, y - 1.5);
    cr.line_to(x, y - 9.5);
    cr.line_to(x + 9.0, y - 1.5);
    cr.line_to(x + 9.0, y + 9.0);
    cr.line_to(x - 9.0, y + 9.0);
    cr.close_path();
    cr.move_to(x - 3.0, y + 9.0);
    cr.line_to(x - 3.0, y + 2.0);
    cr.line_to(x + 3.0, y + 2.0);
    cr.line_to(x + 3.0, y + 9.0);
}

/// The warning on an account whose sign-in ran out.
fn badge(cr: &cairo::Context, x: f64, y: f64) {
    let look = theme::look();
    cr.new_path();
    cr.arc(x, y, 9.0, 0.0, std::f64::consts::TAU);
    theme::set_source(cr, &look.palette.danger, 1.0);
    let _ = cr.fill();
    theme::set_source(cr, &look.palette.on_danger, 1.0);
    cr.set_line_width(1.5);
    cr.move_to(x, y - 4.0);
    cr.line_to(x, y + 1.0);
    cr.move_to(x, y + 4.0);
    cr.line_to(x, y + 4.0);
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use autark_accounts::model;

    use super::*;

    fn account(provider: &str, expired: bool) -> Account {
        let mut account = model::preset(provider, "ada@example.org").unwrap();
        account.sign_in_expired = expired;
        account
    }

    fn said(nodes: &[Node]) -> Vec<(&str, State)> {
        nodes
            .iter()
            .map(|node| (node.label.as_str(), node.state))
            .collect()
    }

    #[test]
    fn an_account_s_line_says_how_it_stands() {
        let accounts = [account("google", true), account("fastmail", false)];
        assert_eq!(
            said(&nodes(&accounts, &[], None)),
            [("Google", State::Ran), ("Fastmail", State::Joined)]
        );
        // Signing in again is the same account; another one takes a place of its own.
        let waiting = [("google", "Google"), ("outlook", "Microsoft")];
        assert_eq!(
            said(&nodes(&accounts, &waiting, None)),
            [
                ("Google", State::Waiting),
                ("Fastmail", State::Joined),
                ("Microsoft", State::Waiting)
            ]
        );
        assert_eq!(
            said(&nodes(&[], &[], Some(("google", "Google")))),
            [("Google", State::Failed)]
        );
    }

    #[test]
    fn past_four_accounts_the_last_place_says_how_many_more() {
        let accounts: Vec<Account> = (0..6).map(|_| account("fastmail", false)).collect();
        let seen = nodes(&accounts, &[], None);
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[3].label, "3 more");
    }
}

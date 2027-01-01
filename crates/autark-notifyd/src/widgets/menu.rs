//! A widget's menu, on a right click: its sizes, edit mode, and Remove.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

use super::grid::{Place, Size};
use super::{Sources, edit};

/// The menu open on the desktop, and the widget it is of.
#[derive(Clone, Default)]
pub(super) struct Held(Rc<RefCell<Option<(Place, gtk::Popover)>>>);

impl Held {
    /// Closes it unless `drawn` still has its widget as and where it was: its ticks would no longer hold.
    pub fn keep<'a>(&self, mut drawn: impl Iterator<Item = &'a Place>) {
        let gone = self
            .0
            .borrow()
            .as_ref()
            .is_some_and(|(of, _)| !drawn.any(|place| place == of));
        if gone {
            self.close();
        }
    }

    pub fn close(&self) {
        // Taken first: closing is heard at once.
        let held = self.0.take();
        if let Some((_, popover)) = held {
            popover.popdown();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Choice {
    Size(Size),
    Edit,
    Remove,
}

/// A line of the menu.
#[derive(PartialEq, Debug)]
pub(super) enum Line {
    Item {
        label: &'static str,
        choice: Choice,
        /// Whether its tick is on; none for a line that has none.
        tick: Option<bool>,
        /// Whether it can be chosen.
        on: bool,
    },
    Rule,
}

/// What the menu of a widget holds: its `sizes`, each called what `word` says, with a tick on the one it has `now`
/// and those that do not fit put out; then edit mode, unless it is open already, and Remove.
pub(super) fn lines(
    sizes: &[Size],
    word: fn(Size) -> &'static str,
    now: Size,
    fits: impl Fn(Size) -> bool,
    editing: bool,
) -> Vec<Line> {
    let mut lines: Vec<Line> = sizes
        .iter()
        .map(|&size| Line::Item {
            label: word(size),
            choice: Choice::Size(size),
            tick: Some(size == now),
            on: size == now || fits(size),
        })
        .collect();
    lines.push(Line::Rule);
    let item = |label, choice| Line::Item {
        label,
        choice,
        tick: None,
        on: true,
    };
    if !editing {
        lines.push(item("Edit widgets…", Choice::Edit));
    }
    lines.push(item("Remove", Choice::Remove));
    lines
}

/// Opens the menu of `lines` on `window` at `x`, `y`; `chosen` hears what is picked.
pub(super) fn open(
    window: &gtk::ApplicationWindow,
    x: f64,
    y: f64,
    lines: Vec<Line>,
    chosen: impl Fn(Choice) + 'static,
) -> gtk::Popover {
    let popover = gtk::Popover::new();
    popover.add_css_class("widget-menu");
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let chosen = Rc::new(chosen);
    for line in lines {
        let Line::Item {
            label,
            choice,
            tick,
            on,
        } = line
        else {
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            continue;
        };
        let button = item(label, tick);
        button.set_sensitive(on);
        let (chosen, menu) = (chosen.clone(), popover.downgrade());
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
            chosen(choice);
        });
        list.append(&button);
    }
    popover.set_child(Some(&list));
    popover.set_parent(window);
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
    popover
}

/// A line's words after a tick's place, which is filled while its tick is on.
fn item(label: &str, tick: Option<bool>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let sign = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sign.set_opacity(if tick == Some(true) { 1.0 } else { 0.0 });
    content.append(&sign);
    content.append(&gtk::Label::builder().label(label).xalign(0.0).build());
    let role = match tick {
        Some(_) => gtk::AccessibleRole::MenuItemCheckbox,
        None => gtk::AccessibleRole::MenuItem,
    };
    let button = gtk::Button::builder()
        .child(&content)
        .accessible_role(role)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(on) = tick {
        let checked = if on {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        };
        button.update_state(&[gtk::accessible::State::Checked(checked)]);
    }
    button
}

/// A right click on `card`, the widget at `place` on the desktop's `window`, opens its menu there. Only the card hears
/// it: a right click on bare desktop is the wallpaper's.
pub(super) fn attach(
    card: &impl IsA<gtk::Widget>,
    window: &gtk::ApplicationWindow,
    sources: &Rc<Sources>,
    place: &Place,
    held: &Held,
) {
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    // Before anything in the card has it.
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (window, sources, place) = (window.downgrade(), Rc::downgrade(sources), place.clone());
    let held = held.clone();
    click.connect_pressed(move |click, _, x, y| {
        let (Some(window), Some(sources), Some(card)) =
            (window.upgrade(), sources.upgrade(), click.widget())
        else {
            return;
        };
        let at = graphene::Point::new(x as f32, y as f32);
        let Some(at) = card.compute_point(&window, &at) else {
            return;
        };
        click.set_state(gtk::EventSequenceState::Claimed);
        let fits = |size| edit::fits(&sources, &place.kind, size);
        let lines = lines(
            edit::sizes(&place.kind),
            edit::size_word,
            place.size,
            fits,
            false,
        );
        let (sources, kind) = (Rc::downgrade(&sources), place.kind.clone());
        let popover = open(
            &window,
            at.x().into(),
            at.y().into(),
            lines,
            move |choice| {
                if let Some(sources) = sources.upgrade() {
                    edit::choose(&sources, &kind, choice);
                }
            },
        );
        held.0.replace(Some((place.clone(), popover)));
    });
    card.add_controller(click);
}

#[cfg(test)]
mod tests {
    use super::Size::{Large, Medium, Small};
    use super::*;

    fn word(size: Size) -> &'static str {
        edit::size_word(size)
    }

    fn item(label: &'static str, choice: Choice, tick: Option<bool>, on: bool) -> Line {
        Line::Item {
            label,
            choice,
            tick,
            on,
        }
    }

    #[test]
    fn a_widgets_menu_is_its_sizes_then_edit_mode_and_remove() {
        assert_eq!(
            lines(
                &[Small, Medium, Large],
                word,
                Medium,
                |size| size != Large,
                false
            ),
            [
                item("Small", Choice::Size(Small), Some(false), true),
                item("Medium", Choice::Size(Medium), Some(true), true),
                // No room for it.
                item("Large", Choice::Size(Large), Some(false), false),
                Line::Rule,
                item("Edit widgets…", Choice::Edit, None, true),
                item("Remove", Choice::Remove, None, true),
            ]
        );
    }

    #[test]
    fn in_edit_mode_the_menu_does_not_offer_edit_mode() {
        assert_eq!(
            lines(&[Small, Medium], word, Small, |_| true, true),
            [
                item("Small", Choice::Size(Small), Some(true), true),
                item("Medium", Choice::Size(Medium), Some(false), true),
                Line::Rule,
                item("Remove", Choice::Remove, None, true),
            ]
        );
    }
}

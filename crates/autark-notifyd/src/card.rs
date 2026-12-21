//! A notification card, the same in banners and the centre: icon, app and time, summary, body,
//! and action buttons.

use std::rc::Rc;
use std::time::SystemTime;

use gtk::glib;
use gtk::prelude::*;

use crate::frost::Slot;
use crate::server::Notification;

type ActionHandler = Box<dyn Fn(u32, &str)>;

/// What a card asks for: invoke an action key on a notification, or dismiss it.
pub struct Handlers {
    pub action: ActionHandler,
    pub dismiss: Box<dyn Fn(u32)>,
}

/// A card. Under Frost it comes wrapped in an overlay, which shows a × at its top left while the pointer is over
/// it; Linen's is the bare card with its × in the top row.
pub fn new(notification: &Notification, handlers: &Rc<Handlers>) -> gtk::Widget {
    let id = notification.id;
    let frost = crate::frost::on();

    let app = gtk::Label::builder()
        .label(&notification.app_name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    app.add_css_class("meta");
    let when = gtk::Label::new(Some(&ago(notification.received)));
    when.add_css_class("meta");
    let close = gtk::Button::with_label("×");
    close.add_css_class("close");
    close.set_tooltip_text(Some("Dismiss"));
    close.connect_clicked({
        let handlers = handlers.clone();
        move |_| (handlers.dismiss)(id)
    });
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if !frost {
        top.append(&app);
    }
    top.append(&when);
    if !frost {
        top.append(&close);
    }

    let summary = gtk::Label::builder()
        .label(&notification.summary)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    summary.add_css_class("summary");

    let text = gtk::Box::new(gtk::Orientation::Vertical, 3);
    text.set_hexpand(true);
    text.append(&top);
    if frost {
        // The title leads, with the time at its right.
        summary.set_wrap(false);
        summary.set_hexpand(true);
        summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
        when.add_css_class("when");
        top.prepend(&summary);
    } else {
        text.append(&summary);
    }
    if !notification.body.is_empty() {
        let body = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(4)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        // The spec allows simple markup; anything Pango can't parse is shown as plain text.
        if gtk::pango::parse_markup(&notification.body, '\0').is_ok() {
            body.set_markup(&notification.body);
        } else {
            body.set_text(&notification.body);
        }
        body.add_css_class("body");
        text.append(&body);
    }
    let buttons: Vec<_> = notification
        .actions
        .iter()
        .filter(|(key, _)| key != "default")
        .collect();
    // A button runs its action and takes the notification away, unless the sender asked it to stay (`resident`).
    let dismiss = crate::server::dismissed_by_button(notification);
    if !buttons.is_empty() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class("actions");
        for (key, label) in buttons {
            let button = gtk::Button::with_label(label);
            button.add_css_class("action");
            button.set_hexpand(true);
            let (handlers, key) = (handlers.clone(), key.clone());
            button.connect_clicked(move |_| {
                (handlers.action)(id, &key);
                if dismiss {
                    (handlers.dismiss)(id);
                }
            });
            row.append(&button);
        }
        text.append(&row);
    }

    let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    card.add_css_class("card");
    if notification.urgency == crate::server::CRITICAL {
        card.add_css_class("critical");
    }
    card.append(&icon(notification));
    card.append(&text);

    // Clicking the card runs its default action if it has one, then dismisses it.
    let has_default = notification.actions.iter().any(|(key, _)| key == "default");
    let click = gtk::GestureClick::new();
    click.connect_released({
        let handlers = handlers.clone();
        move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if has_default {
                (handlers.action)(id, "default");
            }
            (handlers.dismiss)(id);
        }
    });
    card.add_controller(click);
    if !frost {
        return card.upcast();
    }
    let wrapper = gtk::Overlay::new();
    wrapper.add_css_class("banner");
    wrapper.set_child(Some(&card));
    close.set_halign(gtk::Align::Start);
    close.set_valign(gtk::Align::Start);
    wrapper.add_overlay(&close);
    // Invisible until the pointer is over the card, so it takes no clicks meant for the card's corner.
    close.set_can_target(false);
    let hover = gtk::EventControllerMotion::new();
    hover.connect_enter({
        let close = close.downgrade();
        move |_, _, _| {
            if let Some(close) = close.upgrade() {
                close.set_can_target(true);
            }
        }
    });
    hover.connect_leave({
        let close = close.downgrade();
        move |_| {
            if let Some(close) = close.upgrade() {
                close.set_can_target(false);
            }
        }
    });
    wrapper.add_controller(hover);
    wrapper.upcast()
}

/// Puts `card` in its place in a stack, see [`crate::frost::stacks`]: the right class for the cards peeking out
/// under it, or out of sight.
pub fn apply_slot(card: &gtk::Widget, slot: Slot) {
    for class in ["stack-1", "stack-2"] {
        card.remove_css_class(class);
    }
    card.set_visible(slot != Slot::Hidden);
    if let Slot::Front { behind, .. } = slot
        && let Some(class) = crate::frost::stack_class(behind)
    {
        card.add_css_class(class);
    }
}

/// The app's icon from a path or the icon theme; failing that, one named for the app (`Clock` finds `clock` or
/// `autark-clock`); else a tile with the app's initial.
fn icon(notification: &Notification) -> gtk::Widget {
    let name = notification
        .icon
        .strip_prefix("file://")
        .unwrap_or(&notification.icon);
    let theme = gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap());
    let app = notification
        .app_name
        .trim()
        .to_lowercase()
        .replace(' ', "-");
    let image = if name.starts_with('/') {
        Some(gtk::Image::from_file(name))
    } else {
        [name.to_owned(), app.clone(), format!("autark-{app}")]
            .into_iter()
            .find(|name| !name.is_empty() && theme.has_icon(name))
            .map(|name| gtk::Image::from_icon_name(&name))
    };
    if let Some(image) = image {
        if crate::frost::on() {
            image.set_pixel_size(32);
            image.set_tooltip_text(Some(&notification.app_name));
        } else {
            image.set_pixel_size(36);
        }
        image.set_valign(gtk::Align::Start);
        image.add_css_class("app-icon");
        return image.upcast();
    }
    let initial = notification
        .app_name
        .chars()
        .next()
        .unwrap_or('•')
        .to_uppercase()
        .to_string();
    let tile = gtk::Label::new(Some(&initial));
    tile.add_css_class("tile");
    if crate::frost::on() {
        tile.set_tooltip_text(Some(&notification.app_name));
    }
    tile.set_valign(gtk::Align::Start);
    tile.upcast()
}

/// "now", "12 min ago", "1 h ago", then the date.
fn ago(received: SystemTime) -> String {
    let minutes = received
        .elapsed()
        .map(|elapsed| elapsed.as_secs() / 60)
        .unwrap_or(0);
    match minutes {
        0 => "now".to_owned(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => {
            let seconds = received
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            glib::DateTime::from_unix_local(seconds as i64)
                .and_then(|date| date.format("%-d %b"))
                .map(|date| date.to_string())
                .unwrap_or_default()
        }
    }
}

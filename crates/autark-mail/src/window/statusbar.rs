//! The status bar under the sheet, with what can be done about what it says.

use std::cell::RefCell;

use autark_common::kit;
use gtk::prelude::*;

use super::{Mail, ink};
use crate::logic;

pub(super) struct State {
    /// The bar itself: a sign, the words, then their buttons.
    pub bar: gtk::Box,
    /// The place of the sign before the words, hidden while there is none.
    sign: gtk::Box,
    pub status: gtk::Label,
    /// The box after the status, holding its buttons.
    pub actions: gtk::Box,
    /// Next to the status: "Try again" after the accounts could not be loaded, and "Unlock" when the keyring is locked.
    pub retry: gtk::Button,
    pub unlock: gtk::Button,
    /// The button for what the status says, while it has one.
    action: RefCell<Option<gtk::Button>>,
}

impl Default for State {
    fn default() -> Self {
        // A message of any length keeps to the bar: one line, cut short rather than widening the window. The whole
        // text of an error is the tooltip.
        let status = gtk::Label::builder()
            .xalign(0.0)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        status.add_css_class("status");
        let retry = gtk::Button::with_label("Try again");
        let unlock = gtk::Button::with_label("Unlock");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("status-actions");
        actions.append(&retry);
        actions.append(&unlock);
        retry.set_visible(false);
        unlock.set_visible(false);
        unlock.add_css_class("primary");
        let sign = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sign.set_visible(false);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("statusbar");
        bar.append(&sign);
        bar.append(&status);
        bar.append(&actions);
        Self {
            bar,
            sign,
            status,
            actions,
            retry,
            unlock,
            action: RefCell::default(),
        }
    }
}

pub(super) fn say(me: &Mail, text: &str, error: bool) {
    if error {
        errors(me, &[text.to_owned()]);
    } else {
        drop_extras(me);
        me.statusbar.status.remove_css_class("error");
        me.statusbar.status.set_text(text);
        me.statusbar.status.set_tooltip_text(None);
        me.statusbar.unlock.set_visible(false);
    }
}

/// Errors as the backend worded them, said in plain words (see `logic::plain_error`) with the originals as the
/// tooltip; an Unlock button comes with a locked keyring.
pub(super) fn errors(me: &Mail, raw: &[String]) {
    drop_extras(me);
    let mut plain: Vec<String> = raw.iter().map(|why| logic::plain_error(why)).collect();
    plain.dedup();
    me.statusbar.status.add_css_class("error");
    me.statusbar.status.set_text(&plain.join("  ·  "));
    me.statusbar.status.set_tooltip_text(Some(&raw.join("\n")));
    me.statusbar.unlock.set_visible(
        raw.iter()
            .any(|why| autark_accounts::secrets::is_locked(why)),
    );
}

/// `line`, which says whose mail didn't come, with what each server said as the tooltip; an Unlock button comes with
/// a locked keyring.
pub(super) fn missed(me: &Mail, line: &str, raw: &[String]) {
    say(me, line, false);
    me.statusbar.status.add_css_class("error");
    me.statusbar.status.set_tooltip_text(Some(&raw.join("\n")));
    me.statusbar.unlock.set_visible(
        raw.iter()
            .any(|why| autark_accounts::secrets::is_locked(why)),
    );
}

/// Says `text` after `sign`, with a button called `name` beside it that does `action`; whatever is said next takes
/// both away.
pub(super) fn say_with_action(
    me: &Mail,
    sign: &'static str,
    text: &str,
    name: &str,
    action: impl Fn() + 'static,
) {
    say_with_sign(me, sign, text);
    let button = gtk::Button::with_label(name);
    button.connect_clicked(move |_| action());
    me.statusbar.actions.append(&button);
    *me.statusbar.action.borrow_mut() = Some(button);
}

/// Says `text` after a sign (a path on 24 units) for the kind of news it is; whatever is said next takes it away.
#[allow(dead_code)] // No caller until a state of the accounts has a sign.
pub(super) fn say_with_sign(me: &Mail, sign: &'static str, text: &str) {
    say(me, text, false);
    me.statusbar.sign.append(&kit::sign(sign, 14, ink));
    me.statusbar.sign.set_visible(true);
}

/// Takes away the sign and the button that came with what was said last.
fn drop_extras(me: &Mail) {
    if let Some(sign) = me.statusbar.sign.first_child() {
        me.statusbar.sign.remove(&sign);
        me.statusbar.sign.set_visible(false);
    }
    if let Some(button) = me.statusbar.action.borrow_mut().take() {
        me.statusbar.actions.remove(&button);
    }
}

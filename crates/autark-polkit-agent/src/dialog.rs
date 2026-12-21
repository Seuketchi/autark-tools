//! The password dialog: a layer-shell card in the middle of the screen, on the overlay layer, holding the keyboard while
//! it is up, so what is typed goes nowhere else. It shows what polkit asked for and whose password it takes, the
//! helper's prompt, what PAM says, and Cancel and Authenticate.
//!
//! Wayfire blurs a layer surface by its namespace: `autark-polkit-agent`.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::theme;
use autark_polkit_agent::auth::Retry;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use zeroize::Zeroizing;

/// The layer-shell namespace, for the compositor's blur rule.
pub const NAMESPACE: &str = "autark-polkit-agent";
const CSS: &str = include_str!("dialog.css");
const WIDTH: i32 = 400;

/// What the person did with a question.
pub enum Reply {
    Answer(Zeroizing<String>),
    Cancel,
}

/// What the dialog shows for one request.
pub struct Shown<'a> {
    pub icon: &'a str,
    pub message: &'a str,
    pub action_id: &'a str,
    /// Which program is asking, when polkit's details say.
    pub asker: Option<&'a str>,
    pub user: &'a str,
}

/// Where a request's replies go.
type ReplyTo = Box<dyn Fn(Reply)>;

/// The dialog's widgets, made once and shown for each request.
pub struct Dialog {
    window: gtk::Window,
    icon: gtk::Image,
    message: gtk::Label,
    action: gtk::Label,
    asker: gtk::Label,
    who: gtk::Label,
    prompt: gtk::Label,
    secret: gtk::PasswordEntry,
    plain: gtk::Entry,
    info: gtk::Label,
    error: gtk::Label,
    authenticate: gtk::Button,
    /// Where the next reply goes; none while nothing is asked.
    reply: RefCell<Option<ReplyTo>>,
    /// Whether the plain entry is the one asking (a prompt that may be shown).
    echo: std::cell::Cell<bool>,
}

impl Dialog {
    pub fn new() -> Rc<Dialog> {
        theme::install(CSS);
        let window = gtk::Window::new();
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        // No anchors: the compositor puts it in the middle of the output.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_default_size(WIDTH, -1);
        window.set_title(Some("Authentication Required"));
        window.add_css_class("polkit-agent");
        // Frost or not follows the look as it changes, not only as it was when the agent started.
        let frost = |window: &gtk::Window, design| {
            if design == theme::Design::Frost {
                window.add_css_class("frost");
            } else {
                window.remove_css_class("frost");
            }
        };
        frost(&window, theme::look().theme.design);
        {
            let window = window.downgrade();
            theme::on_change(move |look| {
                if let Some(window) = window.upgrade() {
                    frost(&window, look.theme.design);
                }
            });
        }

        let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
        card.add_css_class("card");

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let icon = gtk::Image::new();
        icon.set_pixel_size(32);
        icon.set_valign(gtk::Align::Start);
        icon.add_css_class("glyph");
        head.append(&icon);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
        words.set_hexpand(true);
        let title = label("Authentication Required", "title");
        let message = label("", "message");
        message.set_wrap(true);
        message.set_max_width_chars(44);
        let action = label("", "action");
        action.set_selectable(false);
        words.append(&title);
        words.append(&message);
        words.append(&action);
        let asker = label("", "asker");
        asker.set_wrap(true);
        asker.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        asker.set_max_width_chars(44);
        asker.set_visible(false);
        words.append(&asker);
        head.append(&words);
        card.append(&head);

        let who = label("", "who");
        card.append(&who);
        let prompt = label("", "prompt");
        prompt.set_visible(false);
        card.append(&prompt);
        let secret = gtk::PasswordEntry::new();
        secret.set_show_peek_icon(false);
        card.append(&secret);
        let plain = gtk::Entry::new();
        plain.set_visible(false);
        card.append(&plain);
        let info = label("", "info");
        info.set_wrap(true);
        info.set_visible(false);
        card.append(&info);
        let error = label("", "error");
        error.set_wrap(true);
        error.set_visible(false);
        card.append(&error);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.add_css_class("buttons");
        buttons.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        let authenticate = gtk::Button::with_label("Authenticate");
        authenticate.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&authenticate);
        card.append(&buttons);
        window.set_child(Some(&card));

        let dialog = Rc::new(Dialog {
            window,
            icon,
            message,
            action,
            asker,
            who,
            prompt,
            secret,
            plain,
            info,
            error,
            authenticate,
            reply: RefCell::new(None),
            echo: std::cell::Cell::new(false),
        });

        let weak = Rc::downgrade(&dialog);
        let submit = move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.submit();
            }
        };
        let send = submit.clone();
        dialog.secret.connect_activate(move |_| send());
        let send = submit.clone();
        dialog.plain.connect_activate(move |_| send());
        dialog.authenticate.connect_clicked(move |_| submit());

        let weak = Rc::downgrade(&dialog);
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.cancel();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&dialog);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(dialog) = weak.upgrade() {
                    dialog.cancel();
                }
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
        dialog.window.add_controller(keys);
        dialog
    }

    /// Shows the dialog for a request, nothing asked yet; replies go to `reply`.
    pub fn open(&self, shown: &Shown, reply: impl Fn(Reply) + 'static) {
        let icon = if shown.icon.is_empty() {
            "dialog-password-symbolic"
        } else {
            shown.icon
        };
        self.icon.set_icon_name(Some(icon));
        self.message.set_label(shown.message);
        self.action.set_label(shown.action_id);
        match shown.asker {
            Some(asker) => self.asker.set_label(&format!("Asked by {asker}")),
            None => self.asker.set_label(""),
        }
        self.asker.set_visible(shown.asker.is_some());
        self.who
            .set_label(&format!("Enter the password for {}.", shown.user));
        self.info.set_visible(false);
        self.error.set_visible(false);
        self.waiting();
        *self.reply.borrow_mut() = Some(Box::new(reply));
        self.window.present();
    }

    /// Asks `prompt`; shown as typed only when `echo`.
    pub fn ask(&self, prompt: &str, echo: bool) {
        self.echo.set(echo);
        let prompt = prompt.trim();
        // PAM's usual "Password:" says nothing the field doesn't; anything else is shown above it.
        let usual = prompt.is_empty()
            || prompt
                .trim_end_matches(':')
                .eq_ignore_ascii_case("password");
        self.prompt.set_label(prompt);
        self.prompt.set_visible(!usual);
        self.secret.set_visible(!echo);
        self.plain.set_visible(echo);
        let entry: &gtk::Widget = if echo {
            self.plain.upcast_ref()
        } else {
            self.secret.upcast_ref()
        };
        entry.set_sensitive(true);
        self.authenticate.set_sensitive(true);
        entry.grab_focus();
    }

    /// Something PAM said.
    pub fn say(&self, text: &str, error: bool) {
        let label = if error { &self.error } else { &self.info };
        label.set_label(text);
        label.set_visible(!text.is_empty());
    }

    /// The last try failed: the helper asks again.
    pub fn retry(&self, why: Retry) {
        self.info.set_visible(false);
        self.say(
            match why {
                Retry::Failed => "That password didn't work. Try again.",
                Retry::Refused => {
                    "That can't be sent: it has a line break in it, or it is too long. Try again."
                }
            },
            true,
        );
    }

    /// polkit's helper failed: nothing was changed, and the person is told so instead of the dialog just going.
    pub fn failed(&self) {
        self.waiting();
        self.info.set_visible(false);
        self.say(
            "The password couldn't be checked: polkit's helper failed. Nothing was changed.",
            true,
        );
    }

    /// Closes it.
    pub fn close(&self) {
        self.reply.borrow_mut().take();
        self.clear();
        self.window.set_visible(false);
    }

    /// Nothing to answer: the fields wait for the helper.
    fn waiting(&self) {
        self.clear();
        self.secret.set_sensitive(false);
        self.plain.set_sensitive(false);
        self.authenticate.set_sensitive(false);
    }

    fn clear(&self) {
        self.secret.set_text("");
        self.plain.set_text("");
    }

    fn submit(&self) {
        if !self.authenticate.is_sensitive() {
            return;
        }
        let answer = if self.echo.get() {
            take_text(self.plain.upcast_ref())
        } else {
            take_text(self.secret.upcast_ref())
        };
        self.error.set_visible(false);
        self.waiting();
        if let Some(reply) = self.reply.borrow().as_ref() {
            reply(Reply::Answer(answer));
        }
    }

    fn cancel(&self) {
        let reply = self.reply.borrow_mut().take();
        self.close();
        if let Some(reply) = reply {
            reply(Reply::Cancel);
        }
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class(class);
    label
}

/// What `editable` holds, copied straight from GTK's buffer into memory that is zeroed when dropped, and the field
/// emptied. Not through `text()`: that makes a GString copy that is freed without being zeroed. A GtkPasswordEntry
/// keeps its own text in memory GTK zeroes.
fn take_text(editable: &gtk::Editable) -> Zeroizing<String> {
    let answer = {
        // SAFETY: gtk_editable_get_text returns the editable's own NUL-terminated UTF-8 text, valid until the text
        // changes, and it doesn't change before the copy below is made.
        let text = unsafe {
            std::ffi::CStr::from_ptr(gtk::ffi::gtk_editable_get_text(editable.to_glib_none().0))
        };
        let bytes = text.to_bytes();
        // Room for all of it first, so the String never grows and leaves a copy behind.
        let mut answer = Zeroizing::new(String::with_capacity(bytes.len()));
        answer.push_str(std::str::from_utf8(bytes).unwrap_or_default());
        answer
    };
    editable.set_text("");
    answer
}

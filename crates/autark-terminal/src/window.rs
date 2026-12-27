//! The window: tabs of terminals split into panes, the find bar on the current one, and the confirmation bar for a paste
//! the check finds risky.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use vte::{Terminal, TerminalExt};

use autark_common::app::HeaderRow;
use autark_common::theme::{self, Look};

use crate::config::{self, Config, Scheme};
use crate::find::Find;
use crate::keys::{self, Action};
use crate::pane::Pane;
use crate::split::{Axis, Splits};
use crate::status::{self, Status};
use crate::tabs::Tabs;
use crate::{check, clip, colors, tab};

/// How long a word on a paste or copy that didn't happen stays up.
const NOTICE_FOR: std::time::Duration = std::time::Duration::from_secs(4);

/// What a yes to the question closes.
enum Closing {
    Window,
    Tab(Splits),
    Pane(Terminal),
}

pub struct Window {
    pub window: gtk::ApplicationWindow,
    /// The tabs' pages; the title bar's strip shows their tabs.
    notebook: gtk::Notebook,
    tabs: Rc<Tabs>,
    /// The window's title in the middle of the title bar, up while there is no strip.
    heading: gtk::Label,
    find: Rc<Find>,
    status: Rc<Status>,
    warning: gtk::Revealer,
    warning_text: gtk::Label,
    /// A word on a paste or copy that didn't happen, gone after a while.
    notice: gtk::Revealer,
    notice_text: gtk::Label,
    notice_timer: Rc<RefCell<Option<glib::SourceId>>>,
    /// The paste waiting for a yes, with the terminal it was meant for.
    held: RefCell<Option<(Terminal, String)>>,
    zoom: Cell<f64>,
    /// The link under the last right-click, for the menu's Open link.
    link: RefCell<Option<String>>,
    /// Said yes to closing with programs running in it, or nothing was.
    closing: Cell<bool>,
}

impl Window {
    pub fn new(
        app: &gtk::Application,
        folder: Option<&Path>,
        command: Option<&[String]>,
    ) -> Rc<Self> {
        let notebook = gtk::Notebook::builder()
            .show_tabs(false)
            .show_border(false)
            .hexpand(true)
            .vexpand(true)
            .build();
        let tabs = Tabs::new(&notebook);

        let warning_text = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        let paste_anyway = gtk::Button::with_label("Paste anyway");
        let cancel = gtk::Button::with_label("Cancel");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("paste-warning");
        row.append(&warning_text);
        row.append(&cancel);
        row.append(&paste_anyway);
        let warning = gtk::Revealer::builder()
            .child(&row)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(autark_common::motion::millis(
                autark_common::motion::STANDARD,
            ))
            .build();

        let notice_text = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        let notice_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        notice_row.add_css_class("paste-notice");
        notice_row.append(&notice_text);
        let notice = gtk::Revealer::builder()
            .child(&notice_row)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(autark_common::motion::millis(
                autark_common::motion::STANDARD,
            ))
            .build();

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // Its bottom corners are the window's (terminal.css): what is painted in it stays inside them.
        column.add_css_class("terminal-column");
        column.set_overflow(gtk::Overflow::Hidden);
        column.append(&warning);
        column.append(&notice);
        column.append(&framed(&notebook));
        let status = Status::new();
        column.append(&status.bar);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(900)
            .default_height(560)
            .title("Terminal")
            .child(&column)
            .build();
        window.add_css_class("terminal-window");

        // The title and status bars and the lines between panes are in the body's colours; and when the terminal's own scheme
        // (terminal.toml) isn't the desktop's, the rest of the window's chrome follows the terminal, not the desktop.
        let chrome = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &chrome,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10,
            );
        }
        let restyle = {
            let (window, chrome) = (window.downgrade(), chrome.clone());
            std::rc::Rc::new(move |look: &Look, config: &Config| -> bool {
                let Some(window) = window.upgrade() else {
                    return false;
                };
                colors::mark_translucent(&window, look, config);
                if config.scheme == Scheme::Follow {
                    window.remove_css_class("scheme-override");
                } else {
                    window.add_css_class("scheme-override");
                }
                chrome.load_from_string(&colors::chrome_css(look, config));
                true
            })
        };
        restyle(&theme::look(), &config::current());
        theme::on_change({
            let restyle = restyle.clone();
            move |look| {
                restyle(look, &config::current());
            }
        });
        config::on_change({
            let restyle = restyle.clone();
            move |config| restyle(&theme::look(), config)
        });

        // The title bar: the tabs, or with only one (unless terminal.toml keeps the strip up) the window's title, which the
        // shell changes as it goes.
        autark_common::app::adopt(&window);
        let top = autark_common::app::Header::new("Terminal")
            .compact()
            .class("terminal-titlebar")
            .start(&tabs.strip)
            .install(&window);
        top.title.add_css_class("window-title");
        centre_title(&top);
        window
            .bind_property("title", &top.title, "label")
            .sync_create()
            .build();

        let this = Rc::new(Self {
            window,
            notebook,
            tabs,
            heading: top.title,
            find: Find::new(),
            status,
            warning,
            warning_text,
            notice,
            notice_text,
            notice_timer: Rc::default(),
            held: RefCell::default(),
            zoom: Cell::new(1.0),
            link: RefCell::default(),
            closing: Cell::new(false),
        });

        // Closing the window ends what runs in it, after a yes when a program is running; nothing is left behind
        // without a window.
        this.window.connect_close_request({
            let this = this.clone();
            move |_| {
                let running = running(&this.terminals());
                if !this.closing.get() && !running.is_empty() {
                    this.ask_to_close(&running, Closing::Window);
                    return glib::Propagation::Stop;
                }
                this.end_all();
                if let Some(display) = gdk::Display::default() {
                    gtk::style_context_remove_provider_for_display(&display, &chrome);
                }
                glib::Propagation::Proceed
            }
        });
        this.actions();

        this.tabs.add.connect_clicked({
            let this = this.clone();
            move |_| this.new_tab(this.current_folder().as_deref(), None)
        });
        this.notebook.connect_page_added({
            let this = this.clone();
            move |_, _, _| this.show_tabs()
        });
        this.notebook.connect_page_removed({
            let this = this.clone();
            move |_, _, _| this.show_tabs()
        });
        this.notebook.connect_switch_page({
            let this = this.clone();
            move |_, page, _| {
                let Some(splits) = page.downcast_ref::<Splits>() else {
                    return;
                };
                let terminal = splits.current();
                this.window.set_title(Some(&title_of(&terminal)));
                // The find bar goes with the current pane, and keeps the keys if it had them.
                let finding = this.find.holds_keys();
                // Once the page is up, the pane it was left in gets the keys, not the one GTK finds: by then the
                // notebook may have given them to another of its panes, which made that one the current.
                let this = this.clone();
                glib::idle_add_local_once(move || {
                    if let Some(tab) = this
                        .current_tab()
                        .filter(|tab| tab.terminals().contains(&terminal))
                    {
                        // With the keys in the find bar none are handed over, and the pane is to be the current still.
                        tab.set_current(&terminal);
                        this.retitle(&tab);
                        this.bring_find(finding);
                        this.hand_keys(&terminal);
                    }
                });
            }
        });
        cancel.connect_clicked({
            let this = this.clone();
            move |_| this.drop_held()
        });
        paste_anyway.connect_clicked({
            let this = this.clone();
            move |_| this.paste_held()
        });
        this.shortcuts();
        config::on_change({
            let this = Rc::downgrade(&this);
            move |_| this.upgrade().inspect(|this| this.show_tabs()).is_some()
        });
        this.show_tabs();
        this.new_tab(folder, command);
        this
    }

    /// The tabs, in the order they are shown.
    fn tabs(&self) -> Vec<Splits> {
        (0..self.notebook.n_pages())
            .filter_map(|page| self.notebook.nth_page(Some(page)).and_downcast::<Splits>())
            .collect()
    }

    fn current_tab(&self) -> Option<Splits> {
        self.notebook
            .nth_page(self.notebook.current_page())
            .and_downcast::<Splits>()
    }

    fn terminals(&self) -> Vec<Terminal> {
        self.tabs().iter().flat_map(Splits::terminals).collect()
    }

    /// Ends every tab's programs and lets go of the tabs, so nothing goes on running without a window.
    fn end_all(&self) {
        self.held.borrow_mut().take();
        for terminal in self.terminals() {
            tab::hang_up(&terminal);
        }
        while self.notebook.n_pages() > 0 {
            self.notebook.remove_page(Some(0));
        }
    }

    /// Asks before closing the window, a tab or a pane, saying what would end; Close does it.
    fn ask_to_close(self: &Rc<Self>, running: &[String], closing: Closing) {
        let what = match closing {
            Closing::Window => "window",
            Closing::Tab(_) => "tab",
            Closing::Pane(_) => "pane",
        };
        let (message, detail) = question(running, what);
        let dialog = gtk::AlertDialog::builder()
            .message(message)
            .detail(detail)
            .buttons(["Cancel", "Close"])
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();
        let this = self.clone();
        dialog.choose(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |answer| {
                if answer != Ok(1) {
                    return;
                }
                match &closing {
                    Closing::Window => {
                        this.closing.set(true);
                        this.window.close();
                    }
                    Closing::Tab(splits) => this.close_tab(splits),
                    Closing::Pane(terminal) => this.close_pane(terminal),
                }
            },
        );
    }

    /// Closes a tab as its close button does: after a yes if a program is running in any of its panes.
    fn ask_close_tab(self: &Rc<Self>, splits: &Splits) {
        let running = running(&splits.terminals());
        if running.is_empty() {
            self.close_tab(splits);
        } else {
            self.ask_to_close(&running, Closing::Tab(splits.clone()));
        }
    }

    /// Closes the current pane as Ctrl+Shift+W does: after a yes if a program is running in it. The only pane of a tab is
    /// the tab.
    fn ask_close_pane(self: &Rc<Self>) {
        let Some(splits) = self.current_tab() else {
            return;
        };
        if splits.terminals().len() < 2 {
            self.ask_close_tab(&splits);
            return;
        }
        let terminal = splits.current();
        match tab::running(&terminal) {
            Some(name) => self.ask_to_close(&[name], Closing::Pane(terminal)),
            None => self.close_pane(&terminal),
        }
    }

    /// The right-click menu's actions, on the window.
    fn actions(self: &Rc<Self>) {
        let add = |name: &str, act: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let this = self.clone();
            action.connect_activate(move |_, _| act(&this));
            self.window.add_action(&action);
        };
        add("copy", |this| this.copy());
        add("paste", |this| this.paste(false));
        add("select-all", |this| {
            if let Some(terminal) = this.current() {
                terminal.select_all();
            }
        });
        add("open-link", |this| {
            if let (Some(terminal), Some(uri)) = (this.current(), this.link.borrow().clone()) {
                tab::open(&terminal, &uri);
            }
        });
        add("copy-link", |this| {
            if let Some(uri) = this.link.borrow().as_deref() {
                this.window.clipboard().set_text(uri);
            }
        });
        add("new-tab", |this| {
            this.new_tab(this.current_folder().as_deref(), None)
        });
        add("search", |this| this.open_find());
    }

    /// The menu a right-click on a terminal opens, at the pointer.
    fn menu(self: &Rc<Self>, terminal: &Terminal) {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        // One menu for every click; what can't be done there and then is greyed out.
        let menu = gio::Menu::new();
        let links = gio::Menu::new();
        links.append(Some("Open link"), Some("win.open-link"));
        links.append(Some("Copy link"), Some("win.copy-link"));
        let edit = gio::Menu::new();
        edit.append(Some("Copy"), Some("win.copy"));
        edit.append(Some("Paste"), Some("win.paste"));
        edit.append(Some("Select all"), Some("win.select-all"));
        let more = gio::Menu::new();
        more.append(Some("New tab"), Some("win.new-tab"));
        more.append(Some("Search"), Some("win.search"));
        menu.append_section(None, &edit);
        menu.append_section(None, &crate::integration::menu());
        menu.append_section(None, &links);
        menu.append_section(None, &more);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(terminal);
        terminal.connect_destroy({
            let popover = popover.clone();
            move |_| popover.unparent()
        });
        let this = Rc::downgrade(self);
        click.connect_pressed(move |click, _, x, y| {
            let Some(this) = this.upgrade() else { return };
            let Some(terminal) = click.widget().and_downcast::<Terminal>() else {
                return;
            };
            click.set_state(gtk::EventSequenceState::Claimed);
            // What the menu does, it does to the pane that was clicked.
            terminal.grab_focus();
            let link = tab::link_at(&terminal, x, y);
            let enable = |name: &str, on: bool| {
                if let Some(action) = this
                    .window
                    .lookup_action(name)
                    .and_downcast::<gio::SimpleAction>()
                {
                    action.set_enabled(on);
                }
            };
            enable("copy", terminal.has_selection());
            enable("open-link", link.is_some());
            enable("copy-link", link.is_some());
            this.link.replace(link);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.popup();
        });
        terminal.add_controller(click);
    }

    /// The pane of the current tab that the keys go to.
    fn current(&self) -> Option<Terminal> {
        self.current_tab().map(|splits| splits.current())
    }

    fn current_folder(&self) -> Option<std::path::PathBuf> {
        self.current().and_then(|terminal| tab::folder(&terminal))
    }

    /// The strip of tabs when there are several, or with one when `terminal.toml` asks for it; else the one tab's title.
    fn show_tabs(&self) {
        let up = config::current().tabs.strip_up(self.notebook.n_pages());
        self.tabs.strip.set_visible(up);
        self.heading.set_visible(!up);
    }

    /// The tab's name, and the window's while the tab is up, are its current pane's.
    fn retitle(&self, splits: &Splits) {
        let text = title_of(&splits.current());
        self.tabs.set_title(splits, &text);
        if self.current_tab().as_ref() == Some(splits) {
            self.window.set_title(Some(&text));
            self.status.follow(&splits.current());
        }
    }

    /// A pane for a tab of this window, running as `tab::new` says.
    fn new_pane(self: &Rc<Self>, folder: Option<&Path>, command: Option<&[String]>) -> Pane {
        let terminal = tab::new(folder, command, {
            let this = self.clone();
            move |terminal| this.close_pane(terminal)
        });
        terminal.set_font_scale(self.zoom.get());
        self.menu(&terminal);

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let this = Rc::downgrade(self);
            move |focus| {
                if let Some(this) = this.upgrade()
                    && let Some(terminal) = focus.widget().and_downcast::<Terminal>()
                    && let Some(splits) = splits_of(&terminal)
                {
                    splits.set_current(&terminal);
                    this.find.follow(&terminal);
                    this.retitle(&splits);
                }
            }
        });
        terminal.add_controller(focus);
        // VTE 0.78 wants this read as a "termprop"; the old way still works.
        #[allow(deprecated)]
        terminal.connect_window_title_notify({
            let this = Rc::downgrade(self);
            move |terminal| {
                if let Some(this) = this.upgrade()
                    && let Some(splits) = splits_of(terminal)
                    && splits.current() == *terminal
                {
                    this.retitle(&splits);
                }
            }
        });
        Pane::new(terminal)
    }

    pub fn new_tab(self: &Rc<Self>, folder: Option<&Path>, command: Option<&[String]>) {
        // A tab asked for from the find bar is to type in: with the keys out of the bar, they don't follow it there.
        if self.find.holds_keys()
            && let Some(terminal) = self.current()
        {
            terminal.grab_focus();
        }
        let pane = self.new_pane(folder, command);
        let terminal = pane.terminal.clone();
        let splits = Splits::new(pane);

        let page = self.notebook.append_page(&splits, None::<&gtk::Widget>);
        self.tabs.insert(&splits, {
            let this = Rc::downgrade(self);
            let splits = splits.downgrade();
            move || {
                if let Some(this) = this.upgrade()
                    && let Some(splits) = splits.upgrade()
                {
                    this.ask_close_tab(&splits);
                }
            }
        });
        self.notebook.set_current_page(Some(page));
        terminal.grab_focus();
    }

    /// Makes the current pane two, with a shell in the new one where the old one is. A pane too small for that stays whole.
    fn split(self: &Rc<Self>, axis: Axis) {
        let Some(splits) = self.current_tab() else {
            return;
        };
        if !splits.fits(axis) {
            return;
        }
        let pane = self.new_pane(self.current_folder().as_deref(), None);
        let terminal = pane.terminal.clone();
        splits.split(axis, pane);
        terminal.grab_focus();
        self.retitle(&splits);
    }

    /// Ends what runs in a pane and takes it away, and its tab with it when it was the only one.
    fn close_pane(&self, terminal: &Terminal) {
        tab::hang_up(terminal);
        // None once it has been taken away: its shell ends after that.
        let Some(splits) = splits_of(terminal) else {
            return;
        };
        // The find bar isn't to go with the pane, nor what is typed in it on into a shell.
        let finding = self.find.holds_keys();
        if !splits.remove(terminal) {
            self.close_tab(&splits);
        } else {
            self.retitle(&splits);
            if self.current_tab().as_ref() == Some(&splits) {
                self.hand_keys(&splits.current());
            }
        }
        self.bring_find(finding);
    }

    /// Puts a find bar that is up on the current pane, and the keys back in it when `finding` says they were there.
    fn bring_find(&self, finding: bool) {
        if let Some(terminal) = self.current() {
            self.find.follow(&terminal);
            if finding {
                self.find.focus();
            }
        }
    }

    fn open_find(&self) {
        if let Some(terminal) = self.current() {
            self.find.open(&terminal);
        }
    }

    fn close_tab(&self, splits: &Splits) {
        for terminal in splits.terminals() {
            tab::hang_up(&terminal);
        }
        if let Some(page) = self.notebook.page_num(splits) {
            self.notebook.remove_page(Some(page));
        }
        if self.notebook.n_pages() == 0 {
            self.window.close();
        } else if let Some(terminal) = self.current() {
            self.hand_keys(&terminal);
        }
    }

    /// Gives a pane the keys that nobody asked to move: not while they are in the find bar, or what is being typed
    /// there would go on into a shell.
    fn hand_keys(&self, terminal: &Terminal) {
        if gtk::prelude::GtkWindowExt::focus(&self.window)
            .is_none_or(|focus| !focus.is_ancestor(&self.find.bar))
        {
            terminal.grab_focus();
        }
    }

    fn zoom_by(&self, factor: Option<f64>) {
        let zoom = factor.map_or(1.0, |factor| (self.zoom.get() * factor).clamp(0.5, 4.0));
        self.zoom.set(zoom);
        for terminal in self.terminals() {
            terminal.set_font_scale(zoom);
        }
    }

    /// Ctrl+Shift+V (the clipboard) and Shift+Insert (the selection): what's there goes to the shell, unless it would run by
    /// itself and the paste check's rules find it risky. Middle-click paste isn't covered: VTE hands that click to a program that asked for the
    /// mouse, and there is no way to tell whether one did.
    fn paste(self: &Rc<Self>, selection: bool) {
        let Some(terminal) = self.current() else {
            return;
        };
        let this = self.clone();
        let source = if selection {
            terminal.primary_clipboard()
        } else {
            terminal.clipboard()
        };
        clip::read(&source, move |result| {
            let text = match result {
                Ok(text) => text,
                Err(clip::Unpastable::Empty) if selection => {
                    return this.say("Nothing to paste: nothing is selected.");
                }
                Err(why) => return this.say(&why.say()),
            };
            if !check::runs_itself(&text) {
                terminal.paste_text(&text);
                return;
            }
            match check::rules(&text) {
                Some(reason) => {
                    this.warning_text.set_label(&format!(
                        "This paste could do damage: {reason}. Paste it anyway?"
                    ));
                    *this.held.borrow_mut() = Some((terminal, text));
                    this.warning.set_reveal_child(true);
                }
                None => terminal.paste_text(&text),
            }
        });
    }

    /// Ctrl+Shift+C and the menu's Copy: the selection to the clipboard. VTE drops a selection when what is under it
    /// changes (a program redraws), and a program that takes the mouse gets the drag: either way there is nothing to
    /// copy, which is said rather than nothing done.
    fn copy(&self) {
        let Some(terminal) = self.current() else {
            return;
        };
        let selected = terminal
            .text_selected(vte::Format::Text)
            .is_some_and(|text| !text.is_empty());
        if selected {
            terminal.copy_clipboard_format(vte::Format::Text);
        } else {
            self.say(
                "Nothing selected to copy. Where a program uses the mouse, hold Shift to select.",
            );
        }
    }

    /// Says `text` above the terminals for a few seconds.
    fn say(&self, text: &str) {
        self.notice_text.set_label(text);
        self.notice.set_reveal_child(true);
        if let Some(timer) = self.notice_timer.borrow_mut().take() {
            timer.remove();
        }
        let notice = self.notice.downgrade();
        let timer = self.notice_timer.clone();
        *self.notice_timer.borrow_mut() =
            Some(glib::timeout_add_local_once(NOTICE_FOR, move || {
                // It has fired: nothing is left to remove.
                timer.borrow_mut().take();
                if let Some(notice) = notice.upgrade() {
                    notice.set_reveal_child(false);
                }
            }));
    }

    fn paste_held(&self) {
        if let Some((terminal, text)) = self.held.borrow_mut().take() {
            terminal.paste_text(&text);
            terminal.grab_focus();
        }
        self.warning.set_reveal_child(false);
    }

    fn drop_held(&self) {
        self.held.borrow_mut().take();
        self.warning.set_reveal_child(false);
        if let Some(terminal) = self.current() {
            terminal.grab_focus();
        }
    }

    fn shortcuts(self: &Rc<Self>) {
        let controller = gtk::ShortcutController::new();
        // Capture, so VTE doesn't take the keys first.
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        for &(keys, action) in keys::SHORTCUTS {
            let trigger = gtk::ShortcutTrigger::parse_string(keys)
                .expect("a shortcut in keys.rs that GTK can read");
            let this = self.clone();
            let run = gtk::CallbackAction::new(move |_, _| {
                // Where no prompts are to jump between, Ctrl+Shift+Up and Down stay VTE's, which scrolls a line.
                if matches!(
                    action,
                    Action::Shell("shell.previous-prompt" | "shell.next-prompt")
                ) && !this
                    .current()
                    .is_some_and(|terminal| crate::integration::jumps(&terminal))
                {
                    return glib::Propagation::Proceed;
                }
                this.act(action);
                glib::Propagation::Stop
            });
            controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(run)));
        }
        self.window.add_controller(controller);
    }

    /// What a shortcut does.
    fn act(self: &Rc<Self>, action: Action) {
        match action {
            Action::NewTab => self.new_tab(self.current_folder().as_deref(), None),
            Action::Close => self.ask_close_pane(),
            Action::NewWindow => {
                if let Some(app) = self.window.application() {
                    Window::new(&app, self.current_folder().as_deref(), None)
                        .window
                        .present();
                }
            }
            Action::Copy => self.copy(),
            Action::Paste => self.paste(false),
            Action::PasteSelection => self.paste(true),
            Action::Search => self.open_find(),
            Action::ZoomIn => self.zoom_by(Some(1.1)),
            Action::ZoomOut => self.zoom_by(Some(1.0 / 1.1)),
            Action::ZoomReset => self.zoom_by(None),
            Action::NextTab => self.notebook.next_page(),
            Action::PreviousTab => self.notebook.prev_page(),
            Action::Tab(page) => {
                if page < self.notebook.n_pages() {
                    self.notebook.set_current_page(Some(page));
                }
            }
            Action::Split(axis) => self.split(axis),
            Action::Focus(toward) => {
                if let Some(terminal) = self.current_tab().and_then(|tab| tab.neighbour(toward)) {
                    terminal.grab_focus();
                }
            }
            Action::Resize(toward) => {
                if let Some(splits) = self.current_tab() {
                    splits.resize(toward);
                }
            }
            Action::ZoomPane => {
                if let Some(splits) = self.current_tab() {
                    splits.toggle_zoom();
                    splits.current().grab_focus();
                }
            }
            Action::Shell(name) => {
                if let Some(terminal) = self.current() {
                    // It fails only for a name no terminal has.
                    let _ = terminal.activate_action(name, None);
                }
            }
        }
    }
}

/// The notebook as the body's sheet, with an empty box laid over it, exactly: what that box casts around itself is the
/// window's glass (terminal.css, in Frost), round the sheet and never under it, since a body that lets the desktop
/// through is not to be backed by the frame.
fn framed(notebook: &gtk::Notebook) -> gtk::Overlay {
    notebook.add_css_class("terminal-sheet");
    notebook.set_overflow(gtk::Overflow::Hidden);
    let frame = gtk::Box::builder()
        .can_target(false)
        .css_classes(["terminal-frame"])
        .build();
    let overlay = gtk::Overlay::builder()
        .child(notebook)
        .overflow(gtk::Overflow::Hidden)
        .build();
    overlay.add_overlay(&frame);
    overlay
}

/// What the title leaves free at each side of the bar: the window's buttons are at one of them, at either, and the title
/// is in the middle of the whole bar, not of what they leave of it.
const TITLE_SIDE: i32 = 110;

/// Takes the header's title out of its row, where it starts, and lays it over the middle of the bar.
fn centre_title(header: &HeaderRow) {
    let title = &header.title;
    let row = header.handle.child();
    title.unparent();
    header.handle.set_child(None::<&gtk::Widget>);
    let over = gtk::Overlay::new();
    over.set_child(row.as_ref());
    title.set_halign(gtk::Align::Center);
    title.set_margin_start(TITLE_SIDE);
    title.set_margin_end(TITLE_SIDE);
    // The bar under it is what is dragged.
    title.set_can_target(false);
    over.add_overlay(title);
    header.handle.set_child(Some(&over));
}

/// What is running in these panes that closing them would end, by name.
fn running(terminals: &[Terminal]) -> Vec<String> {
    terminals.iter().filter_map(tab::running).collect()
}

/// The tab a pane is in.
fn splits_of(terminal: &Terminal) -> Option<Splits> {
    terminal
        .ancestor(Splits::static_type())
        .and_downcast::<Splits>()
}

/// The question before closing `what`, and what it says will end.
fn question(running: &[String], what: &str) -> (String, String) {
    let names = match running {
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => "A program".to_owned(),
    };
    let verb = if running.len() > 1 { "are" } else { "is" };
    (
        format!("Close this {what}?"),
        format!("{names} {verb} still running in it. Closing ends it."),
    )
}

/// What a terminal's title is for the tab: the program's, or "Terminal". On one line: VTE keeps line breaks out of a
/// title but for Unicode's two separators, which a folder's name can hold.
fn title_of(terminal: &Terminal) -> String {
    #[allow(deprecated)]
    let title = terminal.window_title();
    title
        .map(|title| status::one_line(&title))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Terminal".to_owned())
}

// `gdk` is for the clipboard's types when the bindings need them spelled out.
#[allow(unused_imports)]
use gdk as _;

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{Duration, Instant};

    use autark_common::theme::Design;

    use super::*;

    #[test]
    fn the_question_names_what_would_end() {
        let one = question(&["htop".to_owned()], "window");
        assert_eq!(one.0, "Close this window?");
        assert_eq!(one.1, "htop is still running in it. Closing ends it.");
        let two = question(&["vim".to_owned(), "make".to_owned()], "tab");
        assert_eq!(two.0, "Close this tab?");
        assert_eq!(
            two.1,
            "vim and make are still running in it. Closing ends it."
        );
    }

    /// A process that is there and not a zombie.
    fn alive(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with('Z'))
        })
    }

    pub(crate) fn until(what: &str, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Lets GTK and the shells get on with what they were given.
    pub(crate) fn settled() {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(400) {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The one application of the display tests, which all run on one thread: a second would claim the same path on the bus.
    pub(crate) fn app() -> gtk::Application {
        thread_local!(static APP: std::cell::OnceCell<gtk::Application> = const { std::cell::OnceCell::new() });
        APP.with(|app| {
            app.get_or_init(|| {
                let app = gtk::Application::new(None::<&str>, Default::default());
                app.register(None::<&gio::Cancellable>)
                    .expect("an application with no ID registers without a bus");
                app
            })
            .clone()
        })
    }

    fn shell(window: &Window) -> Option<i32> {
        window
            .current()
            .and_then(|terminal| tab::groups(&terminal))
            .map(|(session, _)| session)
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn closing_one_of_two_windows_ends_its_shell_and_asks_first_when_a_program_runs() {
        let app = app();
        let first = Window::new(&app, None, None);
        let second = Window::new(&app, None, None);
        first.window.present();
        second.window.present();
        until("both shells start", || {
            shell(&first).is_some() && shell(&second).is_some()
        });
        let (gone, kept) = (
            shell(&first).expect("a shell"),
            shell(&second).expect("a shell"),
        );
        first.window.close();
        until("the closed window's shell ends", || !alive(gone));
        assert!(alive(kept), "the other window's shell ended too");

        let terminal = second.current().expect("a tab");
        // A new tab opens where the shell is, even when the shell doesn't say (no OSC 7 from a plain bash).
        terminal.feed_child(b"cd /\n");
        until("the shell's folder is read", || {
            tab::folder(&terminal).as_deref() == Some(Path::new("/"))
        });
        terminal.feed_child(b"exec sleep 300\n");
        until("sleep runs", || {
            tab::running(&terminal).as_deref() == Some("sleep")
        });
        second.window.close();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            glib::MainContext::default().iteration(false);
        }
        assert_eq!(second.notebook.n_pages(), 1, "closed without asking");
        // The yes.
        second.closing.set(true);
        second.window.close();
        until("sleep ends with the window", || !alive(kept));
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn three_panes_have_their_own_folder_and_size_and_a_busy_one_asks_before_closing() {
        let app = app();
        let out =
            std::env::temp_dir().join(format!("autark-terminal-splits-{}", std::process::id()));
        std::fs::create_dir_all(out.join("a/b")).expect("folders");
        let window = Window::new(&app, Some(&out), None);
        window.window.present();
        let ready = |terminal: &Terminal| {
            until("a shell starts", || tab::groups(terminal).is_some());
        };
        // What `command` writes, typed at the shell of `terminal`.
        let ask = |terminal: &Terminal, command: &str, name: &str| {
            let file = out.join(name);
            terminal.feed_child(format!("{command} >'{}'\n", file.display()).as_bytes());
            until(name, || {
                std::fs::read_to_string(&file).is_ok_and(|text| text.ends_with('\n'))
            });
            std::fs::read_to_string(&file)
                .expect("written")
                .trim()
                .to_owned()
        };
        let size = |terminal: &Terminal, name: &str| {
            let text = ask(terminal, "stty size", name);
            let (rows, columns) = text.split_once(' ').expect("rows and columns");
            let number = |text: &str| text.parse::<i64>().expect("a number");
            (number(rows), number(columns))
        };
        let first = window.current().expect("a pane");
        ready(&first);
        settled();
        let whole = size(&first, "whole");
        ask(&first, "cd a && pwd", "pwd-first");
        window.act(Action::Split(Axis::Across));
        let second = window.current().expect("a pane");
        ready(&second);
        assert_eq!(
            ask(&second, "echo $PWD", "pwd-second"),
            out.join("a").display().to_string()
        );
        ask(&second, "cd b && pwd", "pwd-moved");
        window.act(Action::Split(Axis::Down));
        let third = window.current().expect("a pane");
        ready(&third);
        assert_eq!(
            ask(&third, "echo $PWD", "pwd-third"),
            out.join("a/b").display().to_string()
        );
        settled();
        let sizes = [
            size(&first, "size-first"),
            size(&second, "size-second"),
            size(&third, "size-third"),
        ];
        let [left, top, bottom] = sizes;
        assert_eq!(left.0, whole.0, "the left pane keeps the height: {sizes:?}");
        assert!(
            left.1 + top.1 <= whole.1 && left.1 >= whole.1 / 3,
            "{sizes:?}"
        );
        assert_eq!(top.1, bottom.1, "one above the other: {sizes:?}");
        assert!(
            top.0 + bottom.0 <= whole.0 && bottom.0 >= whole.0 / 3,
            "{sizes:?}"
        );

        // Zoomed, the pane has the tab's size; the others hear nothing of it.
        window.act(Action::ZoomPane);
        settled();
        assert_eq!(size(&third, "size-zoomed"), whole);
        window.act(Action::ZoomPane);
        settled();
        assert_eq!(size(&third, "size-back"), bottom);

        third.feed_child(b"sleep 300\n");
        until("sleep runs", || {
            tab::running(&third).as_deref() == Some("sleep")
        });
        let dialogs = || gtk::Window::list_toplevels().len();
        let before = dialogs();
        window.act(Action::Close);
        settled();
        assert_eq!(window.terminals().len(), 3, "closed without asking");
        assert!(dialogs() > before, "nothing asked");

        // A shell that ends takes its pane with it, and the tab stays.
        second.feed_child(b"exit\n");
        until("the pane goes", || window.terminals().len() == 2);
        assert_eq!(window.notebook.n_pages(), 1);
        window.closing.set(true);
        window.window.close();
        until("sleep ends with the window", || {
            tab::groups(&third).is_none()
        });
        std::fs::remove_dir_all(out).expect("tidied");
    }

    /// What `window` paints with no compositor under it, as premultiplied BGRA, and its width in pixels.
    fn rendered(window: &gtk::ApplicationWindow) -> (Vec<u8>, usize) {
        let paintable = gtk::WidgetPaintable::new(Some(window));
        window.queue_draw();
        settled();
        let (width, height) = (window.width(), window.height());
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width.into(), height.into());
        let node = snapshot.to_node().expect("something painted");
        let area = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let renderer = window.renderer().expect("a renderer");
        let texture = renderer.render_texture(&node, Some(&area));
        let stride = texture.width() as usize * 4;
        let mut pixels = vec![0; stride * texture.height() as usize];
        texture.download(&mut pixels, stride);
        (pixels, texture.width() as usize)
    }

    /// The sealed session's theme.toml, set for one test and put back when it ends.
    struct Themed {
        file: std::path::PathBuf,
        before: Option<String>,
    }

    impl Themed {
        /// Call after `app::install`, which is what watches the file.
        fn new() -> Self {
            let file = terminal_toml().with_file_name("theme.toml");
            let before = std::fs::read_to_string(&file).ok();
            Self { file, before }
        }

        fn set(&self, design: Design, window_blur: bool) {
            let name = match design {
                Design::Linen => "linen",
                Design::Frost => "frost",
            };
            std::fs::write(
                &self.file,
                format!("look = \"{name}\"\nwindow_blur = {window_blur}\n"),
            )
            .expect("written");
            until("the look is picked up", || {
                let theme = theme::look().theme.clone();
                theme.design == design && theme.window_blur == window_blur
            });
            settled();
        }
    }

    impl Drop for Themed {
        fn drop(&mut self) {
            // Nothing to do about it here: the session's HOME goes with the session.
            let _ = match &self.before {
                Some(text) => std::fs::write(&self.file, text),
                None => std::fs::remove_file(&self.file),
            };
        }
    }

    /// The window's glass as `rendered` has it: blue, green, red and alpha, premultiplied.
    fn glass() -> [u8; 4] {
        let glass =
            gdk::RGBA::parse(theme::look().palette.glass_window.as_str()).expect("a colour");
        let alpha = glass.alpha();
        [
            glass.blue() * alpha,
            glass.green() * alpha,
            glass.red() * alpha,
            alpha,
        ]
        .map(|part| (part * 255.0).round() as u8)
    }

    fn near(got: &[u8], wanted: [u8; 4]) -> bool {
        got.iter()
            .zip(wanted)
            .all(|(&got, wanted)| got.abs_diff(wanted) <= 2)
    }

    /// The desktop shows through the terminals' bodies and their padding, painted once at the opacity asked for. In
    /// Linen through nothing else: the title bar and the line between two panes stay whole. In Frost the body is a sheet
    /// set 8 px into the window's glass, which is the desktop's whatever the body's scheme, and is round the sheet, never
    /// under it.
    #[gtk::test]
    #[ignore = "needs a display"]
    fn a_translucent_terminal_lets_the_desktop_through_its_body_only() {
        autark_common::app::install(include_str!("terminal.css"));
        let themed = Themed::new();
        themed.set(Design::Linen, false);
        let (window, first, second) = two_panes(&app());
        let display = gdk::Display::default().expect("a display");
        let chrome = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &display,
            &chrome,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10,
        );
        for (design, scheme, opacity) in [
            (Design::Linen, Scheme::Follow, 0.5),
            (Design::Linen, Scheme::Dark, 0.5),
            (Design::Linen, Scheme::Follow, 1.0),
            (Design::Frost, Scheme::Follow, 0.5),
            (Design::Frost, Scheme::Dark, 0.5),
            (Design::Frost, Scheme::Follow, 1.0),
        ] {
            // `window_blur` in Frost, where the glass is 0.57: well apart from a body's 0.5 and from a whole one.
            themed.set(design, design == Design::Frost);
            let look = theme::look();
            let config = config::Config {
                scheme,
                opacity,
                ..Default::default()
            };
            colors::mark_translucent(&window.window, &look, &config);
            let palette = colors::scheme(&look, &config).0;
            if scheme == Scheme::Follow {
                window.window.remove_css_class("scheme-override");
            } else {
                window.window.add_css_class("scheme-override");
            }
            chrome.load_from_string(&colors::chrome_css(&look, &config));
            for terminal in [&first, &second] {
                colors::apply(terminal, &look, &config);
            }
            let (pixels, stride) = rendered(&window.window);
            let alpha = |x: f32, y: f32| pixels[(y as usize * stride + x as usize) * 4 + 3];
            let bounds = |terminal: &Terminal| {
                terminal
                    .compute_bounds(&window.window)
                    .expect("in the window")
            };
            let body = (opacity * 255.0).round() as u8;
            for (name, terminal) in [("left", &first), ("right", &second)] {
                let area = bounds(terminal);
                let (x, y) = (area.x(), area.y());
                let (width, height) = (area.width(), area.height());
                for (spot, at) in [
                    ("top left padding", (x + 3.0, y + 3.0)),
                    ("bottom padding", (x + width / 2.0, y + height - 4.0)),
                    ("right padding", (x + width - 4.0, y + height / 2.0)),
                    ("empty cells", (x + width / 2.0, y + height / 2.0)),
                ] {
                    assert!(
                        alpha(at.0, at.1).abs_diff(body) <= 1,
                        "{scheme:?} {opacity}: {name} {spot} has alpha {}",
                        alpha(at.0, at.1)
                    );
                }
            }
            let (left, right) = (bounds(&first), bounds(&second));
            let middle = left.y() + left.height() / 2.0;
            let mut x = left.x() + left.width();
            assert!(x < right.x(), "a line between the panes");
            while x < right.x() {
                assert_eq!(
                    alpha(x, middle),
                    255,
                    "{scheme:?} {opacity}: between, at {x}"
                );
                x += 1.0;
            }
            let pixel = |x: f32, y: f32| {
                let at = (y as usize * stride + x as usize) * 4;
                &pixels[at..at + 4]
            };
            let (width, height) = (window.window.width() as f32, window.window.height() as f32);
            // Blue, green, red, as the pixels are.
            let [r, g, b] = autark_common::theme::rgb(&palette.sidebar).map(|part| part * 255.0);
            if design == Design::Linen {
                // The title bar is whole, and in the terminal's scheme.
                let wanted = [b, g, r, 255.0].map(|part| part.round() as u8);
                let got = pixel(width / 2.0, 3.0);
                assert!(
                    near(got, wanted),
                    "{scheme:?} {opacity}: title bar {got:?}, wanted {wanted:?}"
                );
                continue;
            }
            // The body in its own scheme's colour, the glass not under it.
            let through = opacity;
            let wanted = [b, g, r, 255.0].map(|part| (part * through).round() as u8);
            let area = bounds(&first);
            let got = pixel(
                area.x() + area.width() / 2.0,
                area.y() + area.height() / 2.0,
            );
            assert!(
                near(got, wanted),
                "{scheme:?} {opacity}: body {got:?}, wanted {wanted:?}"
            );
            let sheet = window
                .notebook
                .compute_bounds(&window.window)
                .expect("in the window");
            let (left, top) = (sheet.x(), sheet.y());
            let (right, bottom) = (left + sheet.width(), top + sheet.height());
            assert_eq!(
                [left, top, width - right, height - bottom],
                [8.0, 44.0, 8.0, 8.0],
                "the sheet's place under a 44 px title bar"
            );
            for (name, x, y) in [
                ("title bar", width / 2.0, 3.0),
                ("left of the sheet", 4.0, height / 2.0),
                ("right of it", width - 4.0, height / 2.0),
                ("under it", width / 2.0, height - 4.0),
                ("in its top left corner", left + 1.0, top + 1.0),
                ("in its bottom right corner", right - 2.0, bottom - 2.0),
            ] {
                assert!(
                    near(pixel(x, y), glass()),
                    "{scheme:?} {opacity}: {name} {:?}, wanted {:?}",
                    pixel(x, y),
                    glass()
                );
            }
            for (x, y) in [(0.0, 0.0), (0.0, height - 1.0), (width - 1.0, height - 1.0)] {
                // Only the shadow is left in the corner, which the glass would be well over.
                let alpha = pixel(x, y)[3];
                assert!(
                    alpha < 32,
                    "the window's corner at {x},{y} has alpha {alpha}"
                );
            }
        }
        gtk::style_context_remove_provider_for_display(&display, &chrome);
        window.closing.set(true);
        window.window.close();
    }

    /// A window with two panes side by side, their shells up.
    fn two_panes(app: &gtk::Application) -> (Rc<Window>, Terminal, Terminal) {
        let window = Window::new(app, None, None);
        window.window.present();
        let first = window.current().expect("a pane");
        settled();
        window.act(Action::Split(Axis::Across));
        let second = window.current().expect("a pane");
        until("both shells start", || {
            tab::groups(&first).is_some() && tab::groups(&second).is_some()
        });
        settled();
        (window, first, second)
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_tabs_name_is_its_panes_title_and_is_read_in_full() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        window.new_tab(None, None);
        let terminals = window.terminals();
        until("both shells start", || {
            terminals.iter().all(|t| tab::groups(t).is_some())
        });
        settled();
        let names = ["vim notes.md", "cargo build"];
        for (terminal, name) in terminals.iter().zip(names) {
            terminal.feed(format!("\x1b]0;{name}\x07").as_bytes());
        }
        settled();
        assert_eq!(strip(&window), names);
        for (_, _, label) in window.tabs.pills() {
            let name = label.label();
            assert!(!label.layout().is_ellipsized(), "{name} is cut short");
        }
        window.closing.set(true);
        window.window.close();
    }

    /// The names on the strip, left to right, after checking that the pills are the notebook's pages in its order.
    fn strip(window: &Window) -> Vec<String> {
        let pills = window.tabs.pills();
        let mut shown = window.tabs.strip.first_child().expect("the scroller");
        while !shown.has_css_class("tab-list") {
            shown = shown.first_child().expect("the list of tabs");
        }
        let mut next = shown.first_child();
        for (splits, pill, _) in &pills {
            assert_eq!(next.as_ref(), Some(pill.upcast_ref()), "out of order");
            next = pill.next_sibling();
            let current = window.current_tab().as_ref() == Some(splits);
            assert_eq!(pill.has_css_class("active"), current, "the filled tab");
        }
        assert!(next.is_none(), "a pill with no tab");
        assert_eq!(
            window.tabs(),
            pills
                .iter()
                .map(|(splits, ..)| splits.clone())
                .collect::<Vec<_>>()
        );
        pills
            .iter()
            .map(|(_, _, label)| label.label().into())
            .collect()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_title_bar_shows_tabs_only_when_there_are_several() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        assert!(!window.tabs.strip.is_visible() && window.heading.is_visible());
        assert!(
            window
                .tabs
                .strip
                .ancestor(gtk::WindowHandle::static_type())
                .is_some()
        );
        window.tabs.add.emit_clicked();
        assert!(window.tabs.strip.is_visible() && !window.heading.is_visible());
        assert_eq!(strip(&window).len(), 2);
        let first = window.tabs.pills().remove(0).1;
        let close = first
            .last_child()
            .and_downcast::<gtk::Button>()
            .expect("a close button");
        close.emit_clicked();
        assert_eq!(strip(&window).len(), 1);
        assert!(!window.tabs.strip.is_visible() && window.heading.is_visible());
        window.closing.set(true);
        window.window.close();
    }

    /// The widgets under `widget`, itself among them.
    fn all_under(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![widget.clone()];
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.extend(all_under(&widget));
            child = widget.next_sibling();
        }
        found
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn one_tabs_title_is_centred_in_the_window_and_clear_of_its_buttons() {
        autark_common::app::install(include_str!("terminal.css"));
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a tab");
        until("the shell starts", || shell(&window).is_some());
        settled();
        let bar = window
            .heading
            .ancestor(gtk::WindowHandle::static_type())
            .expect("in the title bar");
        for name in ["vim", &"a long title ".repeat(30)] {
            terminal.feed(format!("\x1b]0;{name}\x07").as_bytes());
            settled();
            let heading = window.heading.compute_bounds(&bar).expect("laid out");
            let middle = heading.x() + heading.width() / 2.0;
            assert!(
                (middle - bar.width() as f32 / 2.0).abs() <= 1.0,
                "{name}: the title's middle is at {middle} of {}",
                bar.width()
            );
            let buttons: Vec<_> = all_under(&bar)
                .into_iter()
                .filter(|widget| widget.is::<gtk::WindowControls>() && widget.is_visible())
                .filter_map(|widget| widget.compute_bounds(&bar))
                .filter(|bounds| bounds.width() > 0.0)
                .collect();
            assert!(!buttons.is_empty(), "no window buttons");
            for buttons in buttons {
                assert!(
                    heading.x() >= buttons.x() + buttons.width()
                        || heading.x() + heading.width() <= buttons.x(),
                    "{name}: the title is under the window's buttons"
                );
            }
        }
        window.closing.set(true);
        window.window.close();
    }

    /// The sealed session's `terminal.toml`, for a test to write.
    fn terminal_toml() -> std::path::PathBuf {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "this writes terminal.toml, so it runs only in the sealed session, not with HOME={home:?}"
        );
        let file = glib::user_config_dir().join("autark/terminal.toml");
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
        file
    }

    /// Painted as they are in the window. In Linen both take the body's colours, not the desktop's; in Frost the status
    /// line is the window's glass.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_status_bar_and_the_line_between_panes_are_painted_in_the_bodys_colours() {
        let file = terminal_toml();
        autark_common::app::install(include_str!("terminal.css"));
        let themed = Themed::new();
        themed.set(Design::Linen, false);
        let (window, first, second) = two_panes(&app());
        std::fs::write(
            &file,
            "preset = \"iterm2\"\nscheme = \"dark\"\nstatus_bar = true\n",
        )
        .expect("written");
        until("the status bar is up", || window.status.bar.is_visible());
        settled();
        // The colour the window's own rules give the line.
        let css = colors::chrome_css(&theme::look(), &config::current());
        let line = css
            .lines()
            .find(|line| line.contains("separator"))
            .and_then(|line| line.split_once("background-color: #"))
            .and_then(|(_, rest)| rest.get(..6))
            .map(|hex| {
                let part = |at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex");
                [part(4), part(2), part(0), 255]
            })
            .expect("a rule for the lines between panes");
        let pixel = |x: f32, y: f32| {
            let (pixels, stride) = rendered(&window.window);
            let at = (y as usize * stride + x as usize) * 4;
            pixels[at..at + 4].to_vec()
        };
        let bounds = |widget: &gtk::Widget| {
            widget
                .compute_bounds(&window.window)
                .expect("in the window")
        };
        let status = bounds(window.status.bar.upcast_ref());
        // Under its text, clear of the window's corners.
        assert_eq!(
            pixel(status.x() + status.width() / 2.0, status.y() + 2.0),
            [0, 0, 0, 255],
            "the status bar"
        );
        let (left, right) = (bounds(first.upcast_ref()), bounds(second.upcast_ref()));
        let between = left.x() + left.width();
        assert!(between < right.x(), "a line between the panes");
        assert_eq!(
            pixel(between, left.y() + left.height() / 2.0),
            line,
            "the line between the panes"
        );
        // In Frost the status line is on the window's glass; the line between the panes stays the body's.
        themed.set(Design::Frost, false);
        let status = bounds(window.status.bar.upcast_ref());
        let got = pixel(status.x() + status.width() / 2.0, status.y() + 2.0);
        let wanted = glass();
        assert!(
            near(&got, wanted),
            "the status bar {got:?}, wanted {wanted:?}"
        );
        let (left, right) = (bounds(first.upcast_ref()), bounds(second.upcast_ref()));
        let between = left.x() + left.width();
        assert!(between < right.x(), "a line between the panes");
        let got = pixel(between, left.y() + left.height() / 2.0);
        assert_eq!(got[3], 255, "the line between the panes");
        assert!(
            !near(&got, wanted),
            "the line between the panes is not the glass"
        );
        std::fs::remove_file(file).expect("tidied");
        settled();
        window.closing.set(true);
        window.window.close();
    }

    /// The title bar is as `terminal.toml` has it, as it's saved: the strip stays up with one tab when asked, and the bar
    /// is painted in the body's colour in Linen, and in Frost with `iterm2`; else it is Frost's glass.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_title_bar_follows_terminal_toml() {
        let file = terminal_toml();
        autark_common::app::install(include_str!("terminal.css"));
        let themed = Themed::new();
        themed.set(Design::Linen, false);
        let window = Window::new(&app(), None, None);
        window.window.present();
        until("the shell starts", || shell(&window).is_some());
        settled();
        let strip_up = || window.tabs.strip.is_visible() && !window.heading.is_visible();
        let title_up = || !window.tabs.strip.is_visible() && window.heading.is_visible();
        assert!(title_up());

        std::fs::write(
            &file,
            "tabs = \"always\"\npreset = \"iterm2\"\nscheme = \"dark\"\n",
        )
        .expect("written");
        until("the strip is up", strip_up);
        assert_eq!(strip(&window).len(), 1);
        // The bar's fill, over the strip and the title.
        let bar = || {
            settled();
            let (pixels, stride) = rendered(&window.window);
            let at = (3 * stride + stride / 2) * 4;
            pixels[at..at + 4].to_vec()
        };
        // Black, as iterm2's dark body is, in either look.
        until("the bar is black", || bar() == [0, 0, 0, 255]);
        themed.set(Design::Frost, false);
        until("iterm2's bar stays black", || bar() == [0, 0, 0, 255]);
        // Just inside the sheet's top left corner: the black body meets the black bar with no glass between.
        let corner = || {
            settled();
            let (pixels, stride) = rendered(&window.window);
            let sheet = window
                .notebook
                .compute_bounds(&window.window)
                .expect("in the window");
            let at = ((sheet.y() + 1.0) as usize * stride + (sheet.x() + 1.0) as usize) * 4;
            pixels[at..at + 4].to_vec()
        };
        until("the sheet's corner is square", || {
            corner() == [0, 0, 0, 255]
        });
        // Any other preset's title bar is the desktop's glass in Frost.
        std::fs::write(
            &file,
            "tabs = \"always\"\npreset = \"cool\"\nscheme = \"dark\"\n",
        )
        .expect("written");
        until("the bar is the desktop's glass", || near(&bar(), glass()));
        until("the sheet's corner is round again", || {
            near(&corner(), glass())
        });

        std::fs::write(&file, "tabs = \"auto\"\n").expect("written");
        until("the title is back", title_up);
        std::fs::remove_file(file).expect("tidied");
        settled();
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn twelve_tabs_scroll_and_the_current_one_stays_in_sight() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        for _ in 1..12 {
            window.new_tab(None, None);
        }
        until("the shells start", || {
            window.terminals().iter().all(|t| tab::groups(t).is_some())
        });
        settled();
        for (at, terminal) in window.terminals().iter().enumerate() {
            terminal.feed(format!("\x1b]0;a long enough name {at}\x07").as_bytes());
        }
        settled();
        let across = window
            .tabs
            .strip
            .first_child()
            .and_downcast::<gtk::ScrolledWindow>()
            .expect("the scroller")
            .hadjustment();
        assert!(across.upper() > across.page_size(), "nothing to scroll");
        let list = window.tabs.pills()[0].1.parent().expect("the list");
        let in_sight = |at: usize| {
            let bounds = window.tabs.pills()[at]
                .1
                .compute_bounds(&list)
                .expect("laid out");
            let (left, right) = (
                f64::from(bounds.x()),
                f64::from(bounds.x() + bounds.width()),
            );
            left >= across.value() - 1.0 && right <= across.value() + across.page_size() + 1.0
        };
        assert!(in_sight(11), "the last tab, just opened");
        window.act(Action::Tab(0));
        settled();
        assert!(in_sight(0), "the first tab");
        window.act(Action::PreviousTab);
        window.act(Action::Tab(8));
        settled();
        assert!(in_sight(8), "the ninth tab");
        for (_, _, label) in window.tabs.pills() {
            assert!(
                !label.layout().is_ellipsized(),
                "{} is cut short",
                label.label()
            );
        }
        // An ordinary wheel's notch moves the strip sideways.
        let scroller = window.tabs.strip.first_child().expect("the scroller");
        let controllers = scroller.observe_controllers();
        let wheel = (0..controllers.n_items())
            .filter_map(|at| controllers.item(at).and_downcast::<gtk::EventController>())
            .find(|controller| controller.name().as_deref() == Some("strip-wheel"))
            .expect("the strip's wheel");
        let before = across.value();
        wheel.emit_by_name::<bool>("scroll", &[&0.0f64, &-1.0f64]);
        assert_eq!(across.value(), before - 40.0, "one notch back");
        // A narrower window still shows the current tab.
        window.window.set_default_size(420, 560);
        settled();
        assert!(window.window.width() < 500, "the window did not narrow");
        assert!(in_sight(8), "the ninth tab, in a narrow window");
        // Moved in the notebook, as a drag moves it, the strip follows.
        let page = window.tabs()[0].clone();
        window.notebook.reorder_child(&page, Some(5));
        assert_eq!(strip(&window)[5], "a long enough name 0");
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_tab_come_back_to_has_the_keys_in_the_pane_it_was_left_in() {
        let (window, first, _) = two_panes(&app());
        window.act(Action::Focus(crate::split::Direction::Left));
        settled();
        window.act(Action::NewTab);
        settled();
        window.act(Action::PreviousTab);
        settled();
        assert!(window.current().as_ref() == Some(&first), "the other pane");
        assert!(
            gtk::prelude::GtkWindowExt::focus(&window.window).as_ref() == Some(first.upcast_ref()),
            "the keys are elsewhere"
        );
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_shell_that_ends_leaves_the_keys_in_the_find_bar() {
        let (window, _, second) = two_panes(&app());
        window.act(Action::Split(Axis::Down));
        let third = window.current().expect("a pane");
        window.new_tab(None, None);
        let other = window.current().expect("a pane");
        until("the shells start", || {
            tab::groups(&third).is_some() && tab::groups(&other).is_some()
        });
        window.notebook.set_current_page(Some(0));
        settled();
        window.act(Action::Search);
        settled();
        let searching = || {
            gtk::prelude::GtkWindowExt::focus(&window.window)
                .is_some_and(|focus| focus.is_ancestor(&window.find.bar))
        };
        assert!(searching());

        second.feed_child(b"exit\n");
        until("another pane goes", || window.terminals().len() == 3);
        settled();
        assert!(searching(), "another pane of the tab ended");
        other.feed_child(b"exit\n");
        until("another tab goes", || window.notebook.n_pages() == 1);
        settled();
        assert!(searching(), "another tab ended");
        third.feed_child(b"exit\n");
        until("the current pane goes", || window.terminals().len() == 1);
        settled();
        assert!(searching(), "the current pane ended");
        assert_eq!(window.find.terminal(), window.current(), "the bar's pane");
        assert!(
            window.find.bar.parent().is_some(),
            "the bar went with the pane"
        );
        window.closing.set(true);
        window.window.close();
    }

    /// Types in the find bar, as Ctrl+Shift+F and typing do.
    fn look_for(window: &Rc<Window>, text: &str) {
        window.act(Action::Search);
        window.find.entry.set_text(text);
        settled();
    }

    fn keys_in(window: &Window, widget: &impl IsA<gtk::Widget>) -> bool {
        gtk::prelude::GtkWindowExt::focus(&window.window).is_some_and(|focus| {
            focus == *widget.upcast_ref::<gtk::Widget>() || focus.is_ancestor(widget)
        })
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_find_bar_goes_with_the_current_pane_and_counts_there() {
        let (window, first, second) = two_panes(&app());
        first.feed(b"\r\nneedle haystack needle\r\n");
        second.feed(b"\r\nneedle\r\n");
        first.grab_focus();
        look_for(&window, "needle");
        let on = |terminal: &Terminal| {
            window.find.bar.parent().as_ref()
                == Some(Pane::of(terminal).expect("a pane").overlay.upcast_ref())
        };
        assert!(on(&first) && keys_in(&window, &window.find.bar));
        assert_eq!(window.find.count.label(), "1/2");
        second.grab_focus();
        settled();
        assert!(on(&second) && keys_in(&window, &second), "the pane clicked");
        assert_eq!(window.find.count.label(), "1/1");

        // Another tab, with the keys in the bar: it goes there and keeps them.
        window.find.focus();
        window.new_tab(None, None);
        let other = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&other).is_some());
        settled();
        window.find.focus();
        window.act(Action::PreviousTab);
        settled();
        assert!(on(&second), "back on the pane it was left in");
        assert!(keys_in(&window, &window.find.bar), "the keys left the bar");
        assert_eq!(window.current().as_ref(), Some(&second));

        // Escape takes the bar away and gives the pane the keys.
        window.find.entry.emit_stop_search();
        settled();
        assert!(window.find.bar.parent().is_none() && keys_in(&window, &second));
        second.feed(b"needle\r\n");
        second.grab_focus();
        settled();
        assert!(window.find.bar.parent().is_none(), "it came back");
        window.closing.set(true);
        window.window.close();
    }

    /// The matches, each read back from the terminal at the cells it is said to be on.
    fn read_back(window: &Window) -> Vec<String> {
        let terminal = window.find.terminal().expect("a pane");
        window
            .find
            .matches()
            .iter()
            .map(|found| {
                let (text, _) = terminal.text_range_format(
                    vte::Format::Text,
                    found.start.row,
                    found.start.column,
                    found.end.row,
                    found.end.column,
                );
                text.expect("text").replace('\n', "")
            })
            .collect()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn matches_are_where_vte_has_the_text_across_wraps_and_wide_characters() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&terminal).is_some());
        settled();
        // A short scrollback, so that rows are dropped from under the numbering.
        terminal.set_scrollback_lines(60);
        let columns = terminal.column_count() as usize;
        let mut text = "filler\r\n".repeat(300);
        // Across a wrap; a wide one that has no room at a row's end; wide ones before a match; a tab and a mark.
        text.push_str(&format!("{}needle\r\n", "a".repeat(columns - 3)));
        text.push_str(&format!("{}漢字 end\r\n", "b".repeat(columns - 1)));
        text.push_str("漢字漢字 needle\tneedle e\u{301} needle\r\n");
        text.push_str(&"filler\r\n".repeat(5));
        terminal.feed(text.as_bytes());
        settled();
        look_for(&window, "needle|漢字 end");
        window.find.regex.set_active(true);
        settled();
        let wanted = ["needle", "漢字 end", "needle", "needle", "needle"];
        assert_eq!(read_back(&window), wanted);
        // Another letter size puts the lines on other rows.
        for _ in 0..3 {
            window.act(Action::ZoomIn);
        }
        settled();
        assert!((terminal.column_count() as usize) < columns);
        assert_eq!(read_back(&window), wanted, "zoomed in");
        window.act(Action::ZoomReset);
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn enter_steps_through_the_matches_and_scrolls_to_them() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&terminal).is_some());
        settled();
        let filler = "filler\r\n".repeat(200);
        terminal.feed(
            format!("needle one\r\n{filler}needle two\r\n{filler}needle three\r\n").as_bytes(),
        );
        settled();
        let in_sight = || {
            let found = window.find.current().expect("a match");
            let pane = Pane::of(&terminal).expect("a pane");
            pane.row_y(found.start.row).is_some_and(|y| y >= 0.0)
        };
        // The first from the top of the view on.
        look_for(&window, "needle");
        assert_eq!(window.find.count.label(), "3/3");
        assert!(in_sight());
        window.find.entry.emit_activate();
        settled();
        assert_eq!(window.find.count.label(), "1/3", "round to the oldest");
        assert!(in_sight(), "not scrolled to");
        window.find.entry.emit_next_match();
        settled();
        assert_eq!(window.find.count.label(), "2/3");
        assert!(in_sight());
        window.find.entry.emit_previous_match();
        window.find.entry.emit_previous_match();
        settled();
        assert_eq!(window.find.count.label(), "3/3");
        assert!(in_sight());
        // Output that comes while the bar is up is counted, without the view being taken to it.
        window.find.entry.emit_next_match();
        settled();
        let view = terminal.vadjustment().expect("a scroll position").value();
        terminal.feed(b"needle four\r\n");
        settled();
        assert_eq!(window.find.count.label(), "1/4");
        assert_eq!(
            terminal.vadjustment().expect("a scroll position").value(),
            view
        );
        // Enter before the typing has settled looks for what is typed.
        window.find.entry.set_text("needle t");
        window.find.entry.emit_activate();
        assert_eq!(window.find.count.label().split('/').nth(1), Some("2"));
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_bad_regex_is_said_and_case_counts_only_when_asked() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&terminal).is_some());
        settled();
        terminal.feed(b"\r\nNeedle needle a(\r\n");
        look_for(&window, "a(");
        assert_eq!(window.find.count.label(), "1/1", "plain text");
        window.find.regex.set_active(true);
        assert!(window.find.error.is_visible());
        assert!(window.find.error.label().starts_with("Bad regex"));
        assert_eq!(window.find.count.label(), "");
        window.find.regex.set_active(false);
        assert!(!window.find.error.is_visible());
        look_for(&window, "needle");
        assert_eq!(window.find.count.label().split('/').nth(1), Some("2"));
        window.find.case.set_active(true);
        assert_eq!(window.find.count.label(), "1/1");
        window.closing.set(true);
        window.window.close();
    }

    /// Recorded: what one search of a full scrollback costs, the terminal's text read and all.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_search_of_ten_thousand_lines_is_quick() {
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&terminal).is_some());
        settled();
        let line = "the quick brown fox jumps over the lazy dog, 漢字 and all\r\n";
        terminal.feed(line.repeat(10_000).as_bytes());
        settled();
        window.act(Action::Search);
        for wanted in ["nowhere", "fox"] {
            window.find.entry.set_text(wanted);
            let start = Instant::now();
            // Enter looks at once, without waiting for the typing to settle.
            window.find.entry.emit_activate();
            let took = start.elapsed();
            eprintln!("10k rows of a terminal, {wanted:?}: {took:?}");
            assert!(took < Duration::from_millis(500), "{took:?}");
        }
        assert!(
            window.find.count.label().ends_with("/1000+"),
            "{}",
            window.find.count.label()
        );
        window.closing.set(true);
        window.window.close();
    }

    /// A window with one pane, its shell up.
    fn one_pane() -> (Rc<Window>, Terminal) {
        let window = Window::new(&app(), None, None);
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&terminal).is_some());
        settled();
        (window, terminal)
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_pattern_too_slow_is_said_and_not_searched_again_as_output_arrives() {
        let (window, terminal) = one_pane();
        let line = "the quick brown fox jumps over the lazy dog again and again.\r\n";
        terminal.feed(line.repeat(400).as_bytes());
        settled();
        window.act(Action::Search);
        window.find.regex.set_active(true);
        window.find.entry.set_text(r"(\w+\s?)+$");
        let start = Instant::now();
        window.find.entry.emit_activate();
        assert!(start.elapsed() < Duration::from_secs(2));
        // The entry says the typing has settled, too.
        settled();
        assert!(window.find.error.is_visible());
        assert_eq!(window.find.error.label(), "Pattern too slow");
        let said = window.find.count.label();
        terminal.feed(b"\r\nends with a word");
        settled();
        assert_eq!(window.find.count.label(), said, "searched again");
        window.find.regex.set_active(false);
        settled();
        assert!(!window.find.error.is_visible(), "plain text is never slow");
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_pane_the_find_bar_follows_keeps_its_view() {
        let (window, first, second) = two_panes(&app());
        let filler = "filler\r\n".repeat(200);
        first.feed(format!("needle\r\n{filler}").as_bytes());
        second.feed(b"needle\r\n");
        second.grab_focus();
        look_for(&window, "needle");
        let view = || first.vadjustment().expect("a scroll position").value();
        let before = view();
        first.grab_focus();
        settled();
        assert_eq!(window.find.terminal().as_ref(), Some(&first));
        assert_eq!(window.find.count.label(), "1/1");
        assert_eq!(view(), before, "coming to a pane scrolled it");
        // Asked for, the match is brought into sight.
        window.find.entry.emit_activate();
        settled();
        assert!(view() < before);
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_tab_asked_for_from_the_find_bar_gets_the_keys() {
        let (window, first) = one_pane();
        window.act(Action::Search);
        settled();
        assert!(keys_in(&window, &window.find.bar));
        window.act(Action::NewTab);
        settled();
        let new = window.current().expect("a pane");
        assert_ne!(new, first);
        assert!(keys_in(&window, &new), "the keys stayed in the bar");
        assert_eq!(window.find.terminal(), Some(new), "the bar came along");
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn rows_too_far_up_to_be_searched_are_owned_to() {
        let (window, terminal) = one_pane();
        terminal.set_scrollback_lines(60_000);
        terminal.feed(format!("{}needle\r\n", "x\r\n".repeat(1_000)).as_bytes());
        settled();
        look_for(&window, "needle");
        assert_eq!(window.find.count.label(), "1/1", "all of it was searched");
        terminal.feed(format!("{}needle\r\n", "x\r\n".repeat(52_000)).as_bytes());
        settled();
        window.find.entry.set_text("needl");
        window.find.entry.emit_activate();
        assert!(!window.find.error.is_visible(), "not slow, only long");
        assert_eq!(window.find.count.label(), "1/1+");
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_find_bar_stays_inside_a_narrow_pane() {
        autark_common::app::install(include_str!("terminal.css"));
        let (window, _, _) = two_panes(&app());
        window.act(Action::Split(Axis::Across));
        let narrow = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&narrow).is_some());
        settled();
        look_for(&window, "needle");
        let overlay = Pane::of(&narrow).expect("a pane").overlay;
        let bar = window
            .find
            .bar
            .compute_bounds(&overlay)
            .expect("on the pane");
        assert!(
            bar.x() >= 0.0 && bar.x() + bar.width() <= overlay.width() as f32,
            "a bar from {} and {} wide in a pane {} wide",
            bar.x(),
            bar.width(),
            overlay.width()
        );
        assert!(
            overlay.is_clip_overlay(&window.find.bar),
            "narrower still, it is cut off"
        );
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_shell_that_ends_in_a_hidden_pane_leaves_the_zoom() {
        let (window, first, second) = two_panes(&app());
        window.act(Action::Split(Axis::Down));
        let third = window.current().expect("a pane");
        until("a shell starts", || tab::groups(&third).is_some());
        window.act(Action::ZoomPane);
        settled();
        let whole = third.column_count();

        first.feed_child(b"exit\n");
        until("the hidden pane goes", || window.terminals().len() == 2);
        settled();
        let hidden = |terminal: &Terminal| {
            !Pane::of(terminal)
                .expect("a pane")
                .overlay
                .is_child_visible()
        };
        assert!(hidden(&second), "the zoom was dropped");
        assert_eq!(third.column_count(), whole);
        // With no other pane left there is nothing to be zoomed over.
        second.feed_child(b"exit\n");
        until("the last hidden pane goes", || {
            window.terminals().len() == 1
        });
        window.act(Action::Split(Axis::Across));
        settled();
        assert!(!hidden(&third));
        window.closing.set(true);
        window.window.close();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_status_bar_reads_the_current_panes_folder_branch_and_last_exit() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "this writes terminal.toml, so it runs only in the sealed session, not with HOME={home:?}"
        );
        let repository = home.join("status-repository");
        std::fs::create_dir_all(repository.join(".git")).expect("made");
        std::fs::write(repository.join(".git/HEAD"), "ref: refs/heads/work\n").expect("written");
        let settings = glib::user_config_dir().join("autark/terminal.toml");
        let _ = std::fs::remove_file(&settings);

        let app = app();
        let window = Window::new(&app, Some(&repository), None);
        window.window.present();
        let first = window.current().expect("a tab");
        until("the shell starts", || shell(&window).is_some());
        settled();
        assert!(
            !window.status.bar.is_visible(),
            "it is off unless asked for"
        );

        std::fs::write(&settings, "status_bar = true\n").expect("written");
        let reads = |wanted: &[&str]| {
            let read = window.status.reads_out();
            read.len() == wanted.len()
                && read
                    .iter()
                    .zip(wanted)
                    .all(|(one, start)| one.starts_with(start))
        };
        until("the folder and its branch", || {
            window.status.bar.is_visible() && reads(&["~/status-repository", "work"])
        });
        settled();
        let high = window.status.bar.height();

        // Nothing in HEAD or in a folder's name gives the bar a second line.
        std::fs::write(
            repository.join(".git/HEAD"),
            "ref: refs/heads/many\n".repeat(1500),
        )
        .expect("written");
        let broken = repository.join("a\n\n\n\n\n\nb/c\u{2028}\u{2028}\u{2028}d");
        std::fs::create_dir_all(&broken).expect("made");
        first.feed_child(b"cd */*\r");
        until("the folder with the line breaks", || {
            reads(&["~/status-repository/a", "many", "exit 0 · "])
        });
        settled();
        let now = window.status.bar.height();
        assert!(now < high * 3 / 2, "{now} pixels high, one line is {high}");
        std::fs::write(repository.join(".git/HEAD"), "ref: refs/heads/work\n").expect("written");
        first.feed_child(b"cd ~/status-repository\r");
        until("back", || {
            reads(&["~/status-repository", "work", "exit 0 · "])
        });

        first.feed_child(b"false\r");
        until("how it ended", || {
            reads(&["~/status-repository", "work", "exit 1 · "])
        });
        std::fs::write(repository.join(".git/HEAD"), "ref: refs/heads/next\n").expect("written");
        first.feed_child(b"cd .git\r");
        until("a new folder, and the branch read again", || {
            reads(&["~/status-repository/.git", "next", "exit 0 · "])
        });
        first.feed_child(b"cd /\r");
        until("outside a repository", || reads(&["/", "exit 0 · "]));

        // The bar goes with the current pane.
        window.act(Action::Split(Axis::Across));
        let second = window.current().expect("a pane");
        until("the new pane", || reads(&["/"]));
        second.feed_child(b"cd\r");
        until("its own folder", || reads(&["~", "exit 0 · "]));
        first.grab_focus();
        until("back to the first", || reads(&["/", "exit 0 · "]));

        std::fs::remove_file(&settings).expect("removed");
        until("off again", || !window.status.bar.is_visible());
        window.window.destroy();
        std::fs::remove_dir_all(repository).expect("tidied");
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_folder_named_with_line_separators_keeps_the_titles_one_line_high() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "this writes ~/.bashrc, so it runs only in the sealed session, not with HOME={home:?}"
        );
        std::fs::write(home.join(".bashrc"), "PS1='$ '\n").expect("written");
        let folder = home.join("lines\u{2028}\u{2028}\u{2029}end");
        std::fs::create_dir_all(&folder).expect("made");

        let app = app();
        let window = Window::new(&app, None, None);
        window.window.present();
        let first = window.current().expect("a tab");
        until("the shell starts", || shell(&window).is_some());
        settled();
        let high = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Vertical, -1).1;
        // The heading names the one tab, the strip several: each is measured while it is up.
        let heading = high(window.heading.upcast_ref());
        window.new_tab(None, None);
        let second = window.current().expect("a tab");
        until("the shell starts", || shell(&window).is_some());
        settled();
        let strip = high(window.tabs.strip.upcast_ref());

        // The shell puts its folder in the title, which names the window and the tabs.
        for terminal in [&first, &second] {
            terminal.feed_child(b"cd ~/lines*end\r");
        }
        let named = |terminal: &Terminal| title_of(terminal).contains("end");
        until("both titles", || named(&first) && named(&second));
        settled();
        // A replacement character can come from a taller font, but not a line taller.
        let now = high(window.tabs.strip.upcast_ref());
        assert!(now < strip * 3 / 2, "the tabs: {now} high, were {strip}");
        // The heading is the one tab's, up when the other has gone.
        window.close_tab(&window.current_tab().expect("a tab"));
        settled();
        let now = high(window.heading.upcast_ref());
        assert!(
            now < heading * 3 / 2,
            "the title bar: {now} high, was {heading}"
        );
        let title = window.window.title().expect("a title");
        assert!(
            title.contains("lines\u{fffd}\u{fffd}\u{fffd}end"),
            "{title:?}"
        );
        window.closing.set(true);
        window.window.close();
        std::fs::remove_dir_all(folder).expect("tidied");
    }

    /// A copy of `data` as the one type `mime`, held by another program (wl-copy) until it is killed.
    fn offer(window: &Window, mime: &str, data: &[u8]) -> std::process::Child {
        use std::io::Write;
        let mut child = std::process::Command::new("wl-copy")
            .args(["--foreground", "--type", mime])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("wl-copy");
        child
            .stdin
            .take()
            .expect("its stdin")
            .write_all(data)
            .expect("the copy");
        let clipboard = window.window.clipboard();
        until(mime, || clipboard.formats().contain_mime_type(mime));
        child
    }

    /// A window whose one pane runs `cat`, which shows what is pasted as it is.
    fn catting() -> Rc<Window> {
        let home = std::env::var("HOME").expect("HOME");
        assert!(
            home.starts_with("/tmp/lk."),
            "this sets the clipboard: run it only in the sealed session, not with HOME={home}"
        );
        let window = Window::new(&app(), None, Some(&["cat".to_owned()]));
        window.window.present();
        let terminal = window.current().expect("a pane");
        until("cat starts", || {
            tab::running(&terminal).as_deref() == Some("cat")
        });
        until("the window has the keyboard", || window.window.is_active());
        window
    }

    fn screen(window: &Window) -> String {
        window
            .current()
            .and_then(|terminal| terminal.text_format(vte::Format::Text))
            .map(|text| text.to_string())
            .unwrap_or_default()
    }

    /// Pastes what `mime` holds and says what the screen shows after.
    fn pasted(window: &Rc<Window>, mime: &str, data: &[u8]) -> String {
        let mut source = offer(window, mime, data);
        window.act(Action::Paste);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) && screen(window).trim().is_empty() {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }
        settled();
        let _ = source.kill();
        let _ = source.wait();
        let text = screen(window);
        // Ctrl+U: cat's line is had back empty for the next one.
        if let Some(terminal) = window.current() {
            terminal.feed_child(b"\x15");
            terminal.reset(true, true);
        }
        settled();
        text.trim().to_owned()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/terminal-paste.sh)"]
    fn clipboard_text_in_any_text_type_pastes() {
        let window = catting();
        let mut missed = Vec::new();
        for (n, mime) in [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "STRING",
            "TEXT",
            "text/plain;charset=UTF-8",
        ]
        .into_iter()
        .enumerate()
        {
            let text = format!("pasted-{n}");
            let got = pasted(&window, mime, text.as_bytes());
            if !got.contains(&text) {
                missed.push(format!("{mime}: {got:?}"));
            }
        }
        window.closing.set(true);
        window.window.close();
        assert!(missed.is_empty(), "nothing pasted from {missed:#?}");
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/terminal-paste.sh)"]
    fn clipboard_files_paste_as_their_paths_quoted() {
        let window = catting();
        let got = pasted(
            &window,
            "text/uri-list",
            b"# a comment\r\nfile:///tmp/a%20b\r\nfile:///tmp/it's\r\nfile:///tmp/plain\r\n",
        );
        window.closing.set(true);
        window.window.close();
        assert_eq!(got, r#"'/tmp/a b' '/tmp/it'\''s' /tmp/plain"#);
    }

    /// Presses `key` in the sealed session's compositor, as the user would (tests/look/wf.py).
    fn press(key: &str) {
        let wf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/look/wf.py");
        let status = std::process::Command::new("python3")
            .arg("-I")
            .arg(wf)
            .args(["key", key])
            .status()
            .expect("wf.py");
        assert!(status.success(), "wf.py key {key}");
        settled();
    }

    /// What another program gets when it pastes, given 3 s.
    fn read_from_outside() -> String {
        let child = std::process::Command::new("timeout")
            .args(["3", "wl-paste", "--no-newline"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("wl-paste");
        let child = RefCell::new(Some(child));
        let done = RefCell::new(None);
        until("wl-paste ends", || {
            let mut slot = child.borrow_mut();
            if let Some(running) = slot.as_mut()
                && running.try_wait().expect("waited").is_some()
            {
                *done.borrow_mut() = slot.take();
            }
            slot.is_none()
        });
        let output = done
            .take()
            .expect("ended")
            .wait_with_output()
            .expect("its output");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/terminal-paste.sh)"]
    fn clipboard_copy_outlives_the_pane_it_was_made_in() {
        let window = catting();
        window.act(Action::Split(Axis::Across));
        let pane = window.current().expect("a second pane");
        until("its shell starts", || tab::groups(&pane).is_some());
        pane.feed_child(b"echo copied-here\n");
        until("the echo", || screen(&window).contains("\ncopied-here"));
        // A key of the user's, as with Ctrl+Shift+C: Wayland takes a copy only from the app the last input went to.
        press("KEY_LEFTSHIFT");
        pane.select_all();
        window.act(Action::Copy);
        settled();
        assert!(
            read_from_outside().contains("copied-here"),
            "not even before the pane closed"
        );
        window.close_pane(&pane);
        settled();
        let got = read_from_outside();
        window.closing.set(true);
        window.window.close();
        assert!(
            got.contains("copied-here"),
            "after the pane closed, the clipboard held {got:?}"
        );
    }

    /// What the window says about a paste or copy that didn't happen, while it says it.
    fn notice(window: &Window) -> Option<String> {
        window
            .notice
            .reveals_child()
            .then(|| window.notice_text.label().to_string())
    }

    /// Pastes from a clipboard that can give nothing to paste, and says what the window said; the screen stays empty.
    fn refused(window: &Rc<Window>) -> String {
        window.act(Action::Paste);
        let start = Instant::now();
        while start.elapsed() < clip::ANSWER_WITHIN + Duration::from_secs(2)
            && notice(window).is_none()
        {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }
        settled();
        assert_eq!(screen(window).trim(), "", "something was pasted");
        let said = notice(window).unwrap_or_default();
        window.notice.set_reveal_child(false);
        said
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/terminal-paste.sh)"]
    fn clipboard_what_cannot_paste_says_why() {
        let window = catting();

        let mut picture = offer(&window, "image/png", b"\x89PNG\r\n");
        let said = refused(&window);
        let _ = (picture.kill(), picture.wait());
        assert!(said.contains("picture"), "{said:?}");

        // An app that never hands its copy over (stopped, here).
        let mut stuck = offer(&window, "text/plain;charset=utf-8", b"never");
        let stopped = std::process::Command::new("kill")
            .args(["-STOP", &stuck.id().to_string()])
            .status()
            .expect("kill");
        assert!(stopped.success());
        let said = refused(&window);
        let _ = (stuck.kill(), stuck.wait());
        assert!(said.contains("didn't hand it over"), "{said:?}");

        // Emptied, as when the app that copied has closed.
        let cleared = std::process::Command::new("wl-copy")
            .arg("--clear")
            .status()
            .expect("wl-copy --clear");
        assert!(cleared.success());
        let clipboard = window.window.clipboard();
        until("the clipboard empties", || {
            clipboard.formats().mime_types().is_empty()
        });
        let said = refused(&window);
        assert!(said.contains("empty"), "{said:?}");

        // And after all that, a paste that can happen does.
        assert!(pasted(&window, "text/plain;charset=utf-8", b"fine-after").contains("fine-after"));

        // GNOME's list of copied files by itself.
        let got = pasted(
            &window,
            "x-special/gnome-copied-files",
            b"copy\nfile:///tmp/x%20y",
        );
        assert_eq!(got, "'/tmp/x y'");

        // A copy with nothing selected says so.
        window.current().expect("a pane").unselect_all();
        window.act(Action::Copy);
        let said = notice(&window).unwrap_or_default();
        window.closing.set(true);
        window.window.close();
        assert!(said.contains("Nothing selected"), "{said:?}");
    }
}

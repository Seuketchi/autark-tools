//! The window: tabs of terminals, a search bar, and the confirmation bar for a paste the check finds risky.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use vte::{Terminal, TerminalExt};

use autark_common::theme::{self, Look};

use crate::config::{self, Config, Scheme};
use crate::{check, colors, tab};

/// PCRE2_CASELESS | PCRE2_UTF | PCRE2_MULTILINE, which VTE's search wants spelled out.
const SEARCH_FLAGS: u32 = 0x0000_0008 | 0x0008_0000 | 0x0000_0400;

pub struct Window {
    pub window: gtk::ApplicationWindow,
    notebook: gtk::Notebook,
    search_bar: gtk::SearchBar,
    search: gtk::SearchEntry,
    warning: gtk::Revealer,
    warning_text: gtk::Label,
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
            .scrollable(true)
            .show_border(false)
            .hexpand(true)
            .vexpand(true)
            .build();
        notebook.add_css_class("tabs");
        let add = gtk::Button::from_icon_name("list-add-symbolic");
        add.add_css_class("flat");
        add.set_tooltip_text(Some("New tab (Ctrl+Shift+T)"));
        notebook.set_action_widget(&add, gtk::PackType::End);

        let search = gtk::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text("Search")
            .build();
        let search_bar = gtk::SearchBar::builder().child(&search).build();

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

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&search_bar);
        column.append(&warning);
        column.append(&notebook);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(900)
            .default_height(560)
            .title("Terminal")
            .child(&column)
            .build();
        window.add_css_class("terminal-window");

        // When the terminal's own scheme (terminal.toml) isn't the desktop's, the window's chrome follows the terminal, not the desktop.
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
                if config.scheme == Scheme::Follow {
                    window.remove_css_class("scheme-override");
                    chrome.load_from_string("");
                } else {
                    window.add_css_class("scheme-override");
                    chrome.load_from_string(&colors::chrome_css(
                        &colors::scheme(look, config).0,
                        look.theme.dots(),
                    ));
                }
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

        // The title bar: the window's title, which the shell changes as it goes, in the app header.
        autark_common::app::adopt(&window);
        let top = autark_common::app::Header::new("Terminal")
            .class("terminal-titlebar")
            .install(&window);
        top.title.add_css_class("window-title");
        window
            .bind_property("title", &top.title, "label")
            .sync_create()
            .build();

        let this = Rc::new(Self {
            window,
            notebook,
            search_bar,
            search,
            warning,
            warning_text,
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
                let running = this.running();
                if !this.closing.get() && !running.is_empty() {
                    this.ask_to_close(&running, None);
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

        add.connect_clicked({
            let this = this.clone();
            move |_| this.new_tab(this.current_folder().as_deref(), None)
        });
        this.notebook.connect_page_added({
            let this = this.clone();
            move |_, _, _| this.show_tabs_if_several()
        });
        this.notebook.connect_page_removed({
            let this = this.clone();
            move |_, _, _| this.show_tabs_if_several()
        });
        this.notebook.connect_switch_page({
            let this = this.clone();
            move |_, page, _| {
                if let Some(terminal) = page.downcast_ref::<Terminal>() {
                    this.window.set_title(Some(&title_of(terminal)));
                }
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
        this.search.connect_search_changed({
            let this = this.clone();
            move |entry| this.search_for(&entry.text())
        });
        // Enter finds the next one, as Ctrl+G does.
        this.search.connect_activate({
            let this = this.clone();
            move |_| {
                if let Some(terminal) = this.current() {
                    terminal.search_find_next();
                }
            }
        });
        // A closed search leaves no highlight behind.
        this.search_bar.connect_search_mode_enabled_notify({
            let this = this.clone();
            move |bar| {
                if !bar.is_search_mode()
                    && let Some(terminal) = this.current()
                {
                    terminal.search_set_regex(None, 0);
                }
            }
        });
        this.search.connect_next_match({
            let this = this.clone();
            move |_| {
                if let Some(terminal) = this.current() {
                    terminal.search_find_next();
                }
            }
        });
        this.search.connect_previous_match({
            let this = this.clone();
            move |_| {
                if let Some(terminal) = this.current() {
                    terminal.search_find_previous();
                }
            }
        });
        this.search.connect_stop_search({
            let this = this.clone();
            move |_| {
                this.search_bar.set_search_mode(false);
                if let Some(terminal) = this.current() {
                    terminal.grab_focus();
                }
            }
        });
        this.shortcuts();
        this.new_tab(folder, command);
        this
    }

    /// What is running in each tab that closing would end, by name.
    fn running(&self) -> Vec<String> {
        self.terminals().iter().filter_map(tab::running).collect()
    }

    fn terminals(&self) -> Vec<Terminal> {
        (0..self.notebook.n_pages())
            .filter_map(|page| {
                self.notebook
                    .nth_page(Some(page))
                    .and_downcast::<Terminal>()
            })
            .collect()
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

    /// Asks before closing the window (`tab` None) or one tab, saying what would end; Close does it.
    fn ask_to_close(self: &Rc<Self>, running: &[String], tab: Option<Terminal>) {
        let (message, detail) = question(running, tab.is_none());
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
                match &tab {
                    Some(terminal) => this.close_tab(terminal),
                    None => {
                        this.closing.set(true);
                        this.window.close();
                    }
                }
            },
        );
    }

    /// Closes a tab as its close button and Ctrl+Shift+W do: after a yes if a program is running in it.
    fn ask_close_tab(self: &Rc<Self>, terminal: &Terminal) {
        match tab::running(terminal) {
            Some(name) => self.ask_to_close(&[name], Some(terminal.clone())),
            None => self.close_tab(terminal),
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
        add("copy", |this| {
            if let Some(terminal) = this.current() {
                terminal.copy_clipboard_format(vte::Format::Text);
            }
        });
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
        add("search", |this| {
            this.search_bar.set_search_mode(true);
            this.search.grab_focus();
        });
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

    fn current(&self) -> Option<Terminal> {
        self.notebook
            .nth_page(self.notebook.current_page())
            .and_downcast::<Terminal>()
    }

    fn current_folder(&self) -> Option<std::path::PathBuf> {
        self.current().and_then(|terminal| tab::folder(&terminal))
    }

    fn show_tabs_if_several(&self) {
        self.notebook.set_show_tabs(self.notebook.n_pages() > 1);
    }

    pub fn new_tab(self: &Rc<Self>, folder: Option<&Path>, command: Option<&[String]>) {
        let terminal = tab::new(folder, command, {
            let this = self.clone();
            move |terminal| this.close_tab(terminal)
        });
        terminal.set_font_scale(self.zoom.get());
        self.menu(&terminal);

        let title = gtk::Label::builder()
            .label("Terminal")
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(22)
            .build();
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.add_css_class("tab-close");
        let label = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        label.append(&title);
        label.append(&close);
        close.connect_clicked({
            let this = self.clone();
            let terminal = terminal.clone();
            move |_| this.ask_close_tab(&terminal)
        });
        terminal.connect_window_title_notify({
            let this = self.clone();
            let title = title.clone();
            move |terminal| {
                let text = title_of(terminal);
                title.set_label(&text);
                if this.current().as_ref() == Some(terminal) {
                    this.window.set_title(Some(&text));
                }
            }
        });

        let page = self.notebook.append_page(&terminal, Some(&label));
        self.notebook.set_tab_reorderable(&terminal, true);
        self.notebook.set_current_page(Some(page));
        terminal.grab_focus();
    }

    fn close_tab(&self, terminal: &Terminal) {
        tab::hang_up(terminal);
        if let Some(page) = self.notebook.page_num(terminal) {
            self.notebook.remove_page(Some(page));
        }
        if self.notebook.n_pages() == 0 {
            self.window.close();
        } else if let Some(terminal) = self.current() {
            terminal.grab_focus();
        }
    }

    fn zoom_by(&self, factor: Option<f64>) {
        let zoom = factor.map_or(1.0, |factor| (self.zoom.get() * factor).clamp(0.5, 4.0));
        self.zoom.set(zoom);
        for page in 0..self.notebook.n_pages() {
            if let Some(terminal) = self
                .notebook
                .nth_page(Some(page))
                .and_downcast::<Terminal>()
            {
                terminal.set_font_scale(zoom);
            }
        }
    }

    fn search_for(&self, text: &str) {
        let Some(terminal) = self.current() else {
            return;
        };
        if text.is_empty() {
            terminal.search_set_regex(None, 0);
            return;
        }
        match vte::Regex::for_search(&glib::Regex::escape_string(text), SEARCH_FLAGS) {
            Ok(regex) => {
                terminal.search_set_regex(Some(&regex), 0);
                terminal.search_set_wrap_around(true);
                terminal.search_find_next();
            }
            Err(error) => eprintln!("autark-terminal: search: {error}"),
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
        source.read_text_async(None::<&gio::Cancellable>, move |result| {
            let Ok(Some(text)) = result else { return };
            let text = text.to_string();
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
        let add = |keys: &str, action: Box<dyn Fn() + 'static>| {
            if let Some(trigger) = gtk::ShortcutTrigger::parse_string(keys) {
                let action = gtk::CallbackAction::new(move |_, _| {
                    action();
                    glib::Propagation::Stop
                });
                controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
            }
        };
        let this = self.clone();
        add(
            "<Control><Shift>t",
            Box::new({
                let this = this.clone();
                move || this.new_tab(this.current_folder().as_deref(), None)
            }),
        );
        add(
            "<Control><Shift>w",
            Box::new({
                let this = this.clone();
                move || {
                    if let Some(terminal) = this.current() {
                        this.ask_close_tab(&terminal);
                    }
                }
            }),
        );
        add(
            "<Control><Shift>n",
            Box::new({
                let this = this.clone();
                move || {
                    if let Some(app) = this.window.application() {
                        Window::new(&app, this.current_folder().as_deref(), None)
                            .window
                            .present();
                    }
                }
            }),
        );
        add(
            "<Control><Shift>c",
            Box::new({
                let this = this.clone();
                move || {
                    if let Some(terminal) = this.current() {
                        terminal.copy_clipboard_format(vte::Format::Text);
                    }
                }
            }),
        );
        add(
            "<Control><Shift>v",
            Box::new({
                let this = this.clone();
                move || this.paste(false)
            }),
        );
        add(
            "<Shift>Insert",
            Box::new({
                let this = this.clone();
                move || this.paste(true)
            }),
        );
        add(
            "<Control><Shift>f",
            Box::new({
                let this = this.clone();
                move || {
                    this.search_bar.set_search_mode(true);
                    this.search.grab_focus();
                }
            }),
        );
        for keys in ["<Control>plus", "<Control>equal", "<Control>KP_Add"] {
            add(
                keys,
                Box::new({
                    let this = this.clone();
                    move || this.zoom_by(Some(1.1))
                }),
            );
        }
        for keys in ["<Control>minus", "<Control>KP_Subtract"] {
            add(
                keys,
                Box::new({
                    let this = this.clone();
                    move || this.zoom_by(Some(1.0 / 1.1))
                }),
            );
        }
        for keys in ["<Control>0", "<Control>KP_0"] {
            add(
                keys,
                Box::new({
                    let this = this.clone();
                    move || this.zoom_by(None)
                }),
            );
        }
        add(
            "<Control>Page_Down",
            Box::new({
                let this = this.clone();
                move || this.notebook.next_page()
            }),
        );
        add(
            "<Control>Page_Up",
            Box::new({
                let this = this.clone();
                move || this.notebook.prev_page()
            }),
        );
        for page in 1..=9u32 {
            add(
                &format!("<Alt>{page}"),
                Box::new({
                    let this = this.clone();
                    move || {
                        if page - 1 < this.notebook.n_pages() {
                            this.notebook.set_current_page(Some(page - 1));
                        }
                    }
                }),
            );
        }
        self.window.add_controller(controller);
    }
}

/// The question before closing, and what it says will end.
fn question(running: &[String], window: bool) -> (String, String) {
    let what = if window { "window" } else { "tab" };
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

/// What a terminal's title is for the tab: the program's, or "Terminal".
fn title_of(terminal: &Terminal) -> String {
    terminal
        .window_title()
        .map(|title| title.to_string())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Terminal".to_owned())
}

// `gdk` is for the clipboard's types when the bindings need them spelled out.
#[allow(unused_imports)]
use gdk as _;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn the_question_names_what_would_end() {
        let one = question(&["htop".to_owned()], true);
        assert_eq!(one.0, "Close this window?");
        assert_eq!(one.1, "htop is still running in it. Closing ends it.");
        let two = question(&["vim".to_owned(), "make".to_owned()], false);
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

    fn until(what: &str, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn shell(window: &Window) -> Option<i32> {
        window
            .current()
            .and_then(|terminal| tab::groups(&terminal))
            .map(|(session, _)| session)
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn closing_one_of_two_windows_ends_its_shell_and_asks_first_when_a_program_runs() {
        gtk::init().expect("a display");
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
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
}

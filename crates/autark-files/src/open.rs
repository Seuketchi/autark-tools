//! Opening: an item in its default app or a folder in the window, Open With, and the command
//! line (`autark-files [folder…]`).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::App;
use crate::edit;
use crate::entry::Entry;
use crate::listing;
use crate::menus::{self, Ctx, Section};
use crate::nav::{self, Location};
use crate::speak;
use crate::state;
use crate::window::{Mode, Window};

pub const ACTIONS: &[&str] = &[
    "open",
    "open-with",
    "open-other-app",
    "open-terminal",
    "copy-path",
];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[
    ("open", &["<Control>o"]),
    ("copy-path", &["<Control><Alt>c"]),
];
/// Ctrl+Down opens, as in Finder; on the views only, where the arrows are the views'.
pub const KEYS: &[(&str, &str)] = &[("<Control>Down", "open")];

/// A double click or Enter on an item opens it, or picks it where the window picks.
pub fn install_activate(win: &Rc<Window>) {
    let me = win.me.clone();
    win.grid.connect_activate(move |_, position| {
        if let Some(this) = me.upgrade() {
            activate(&this, position);
        }
    });
    let me = win.me.clone();
    win.list.connect_activate(move |_, position| {
        if let Some(this) = me.upgrade() {
            activate(&this, position);
        }
    });
}

pub fn install(win: &Rc<Window>) {
    install_activate(win);
    let me = win.me.clone();
    win.info.open.connect_clicked(move |_| {
        if let Some(this) = me.upgrade() {
            open_selected(&this);
        }
    });
    win.add_action("open", open_selected);
    win.add_path_action("open-with", open_with);
    win.add_action("open-other-app", open_other_app);
    win.add_action("open-terminal", open_terminal);
    win.add_action("copy-path", copy_path);
}

pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    if ctx.location == Location::Trash {
        return None;
    }
    match ctx.section {
        Section::Open if !ctx.selected.is_empty() => {
            let open = menus::section(&[("Open", "win.open")]);
            if let Some(with) = open_with_menu(&ctx.selected) {
                open.append_submenu(Some("Open With"), &with);
            }
            Some(open)
        }
        // Where a path is: its own section, which read-only places keep.
        Section::Place => {
            let mut items = Vec::new();
            if !ctx.selected.is_empty() {
                items.push(("Copy Path", "win.copy-path"));
            }
            // A folder to start in: the one selected, or the one shown.
            let folder_here = match ctx.selected.as_slice() {
                [] => matches!(ctx.location, Location::Folder(_)),
                [one] => one.is_dir,
                _ => false,
            };
            if folder_here {
                items.push(("Open in Terminal", "win.open-terminal"));
            }
            (!items.is_empty()).then(|| menus::section(&items))
        }
        _ => None,
    }
}

/// The most windows one request opens: a click on "Show in Folder" for a hundred files doesn't
/// bury the desktop.
const MAX_WINDOWS: usize = 10;

/// Shows `folder` in a window, with `select` selected there: the window already on it if there is
/// one, else a new one. `startup_id` is the caller's startup notification id (empty for none),
/// so the window comes up as the answer to that click.
pub fn show(
    app: &gtk::Application,
    shared: &Rc<App>,
    folder: PathBuf,
    select: &[PathBuf],
    startup_id: &str,
) -> Rc<Window> {
    let existing = shared
        .windows
        .borrow()
        .iter()
        .find(|window| *window.location.borrow() == Location::Folder(folder.clone()))
        .cloned();
    let window = existing.unwrap_or_else(|| Window::new(app, shared, Location::Folder(folder)));
    if !select.is_empty() {
        listing::select_paths(&window, select);
    }
    if !startup_id.is_empty() {
        window.window.set_startup_id(startup_id);
    }
    window.window.present();
    window
}

/// The first `MAX_WINDOWS` of `places`, and how many were left out.
fn capped<T>(mut places: Vec<T>) -> (Vec<T>, usize) {
    let dropped = places.len().saturating_sub(MAX_WINDOWS);
    places.truncate(MAX_WINDOWS);
    (places, dropped)
}

/// What to tell the user about what a request couldn't do: `dropped` places left out past
/// `MAX_WINDOWS`, and `skipped` locations (URIs) that aren't on this computer.
fn notice(dropped: usize, skipped: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    if dropped > 0 {
        parts.push(format!(
            "Opened {MAX_WINDOWS} windows; {dropped} more weren't opened"
        ));
    }
    match skipped {
        [] => {}
        [one] => parts.push(format!(
            "“{one}” isn't on this computer, so it can't be shown here"
        )),
        many => parts.push(format!(
            "{} locations aren't on this computer, so they can't be shown here",
            many.len()
        )),
    }
    (!parts.is_empty()).then(|| parts.join(". "))
}

/// Opens what a request asked for (see `places` for `items`), at most `MAX_WINDOWS` windows, and
/// says what it left out: more than that, and `skipped` locations that aren't local, which get
/// the home folder if that is all there was. Gives the last window and how many items are selected
/// in it.
pub fn show_all(
    app: &gtk::Application,
    shared: &Rc<App>,
    paths: Vec<PathBuf>,
    items: bool,
    skipped: &[String],
    startup_id: &str,
) -> Option<(Rc<Window>, usize)> {
    let (places, dropped) = capped(places(paths, items));
    let mut last = None;
    for (folder, select) in places {
        let window = show(app, shared, folder, &select, startup_id);
        last = Some((window, select.len()));
    }
    if last.is_none() && !skipped.is_empty() {
        last = Some((show(app, shared, glib::home_dir(), &[], startup_id), 0));
    }
    if let Some((window, _)) = &last
        && let Some(text) = notice(dropped, skipped)
    {
        // The window's own listing fills the status bar when it is done, which would wipe this
        // out: say it once that has most likely happened.
        let me = window.me.clone();
        glib::timeout_add_local_once(Duration::from_millis(700), move || {
            if let Some(window) = me.upgrade() {
                listing::say(&window, &text, None);
            }
        });
    }
    last
}

/// Where each place named on the command line or by another app goes: a folder opens as itself,
/// anything else in its folder with it selected. With `items` (Show in Folder) a folder is an
/// item too, selected in its own folder. Several in one folder share a window.
pub fn places(paths: Vec<PathBuf>, items: bool) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut places: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in paths {
        let (folder, select) = if path.is_dir() && !items {
            (path, None)
        } else {
            match path.parent() {
                Some(parent) => (parent.to_path_buf(), Some(path.clone())),
                None => continue,
            }
        };
        let at = match places.iter().position(|(known, _)| *known == folder) {
            Some(at) => at,
            None => {
                places.push((folder, Vec::new()));
                places.len() - 1
            }
        };
        places[at].1.extend(select);
    }
    places
}

/// Opens a window on each folder given, or on the home folder; a file opens its folder with the
/// file selected (`autark-files <file>`).
pub fn command_line(
    app: &gtk::Application,
    shared: &Rc<App>,
    command_line: &gio::ApplicationCommandLine,
) -> glib::ExitCode {
    let mut paths = Vec::new();
    let mut skipped = Vec::new();
    for argument in command_line.arguments().iter().skip(1) {
        let file = command_line.create_file_for_arg(argument);
        match file.path() {
            Some(path) => paths.push(path),
            None => skipped.push(file.uri().to_string()),
        }
    }
    if paths.is_empty() && skipped.is_empty() {
        paths.push(state::start_folder(
            &shared.state.borrow().start,
            &glib::home_dir(),
        ));
    }
    show_all(app, shared, paths, false, &skipped, "");
    glib::ExitCode::SUCCESS
}

fn activate(win: &Window, position: u32) {
    if let Some(entry) = win.entry_at(position) {
        open(win, &entry);
    }
}

fn open_selected(win: &Window) {
    let selected = win.selected();
    if selected.iter().any(|entry| entry.trashed.is_some()) {
        edit::put_back(win);
        return;
    }
    match selected.as_slice() {
        [one] => open(win, one),
        many => many
            .iter()
            .filter(|entry| !entry.is_dir)
            .for_each(|entry| open(win, entry)),
    }
}

fn open(win: &Window, entry: &Entry) {
    if entry.trashed.is_some() {
        return;
    }
    if entry.is_dir {
        nav::go(win, Location::Folder(entry.path.clone()), true);
        return;
    }
    if let Mode::Pick(pick) = &win.mode {
        pick.accept(win, entry);
        return;
    }
    let context = WidgetExt::display(&win.window).app_launch_context();
    let uri = gio::File::for_path(&entry.path).uri();
    if autark_common::launch::handler_for_uri(&uri).is_some() {
        autark_common::launch::open_uri_later("files", &uri, &context);
    } else {
        listing::say(
            win,
            &format!(
                "No app opens “{}”; right-click it for Open With",
                entry.name
            ),
            None,
        );
    }
}

fn open_with(win: &Window, app_id: &str) {
    let Some(app) = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(app_id))
    else {
        return;
    };
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    launch_with(win, &app, &paths);
}

/// Opens `paths` in `app` as its launcher does (the app's own command line, with the files as arguments, never
/// through a shell), so its graphics card switch counts here too.
fn launch_with(win: &Window, app: &gio::AppInfo, paths: &[PathBuf]) {
    let uris: Vec<String> = paths
        .iter()
        .map(|path| gio::File::for_path(path).uri().into())
        .collect();
    let context = WidgetExt::display(&win.window).app_launch_context();
    let (app, me) = (app.clone(), win.me.clone());
    glib::spawn_future_local(async move {
        let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
        let started = autark_common::launch::launch_app(&app, &uris, Some(context.upcast_ref()));
        if let Err(err) = started.await
            && let Some(win) = me.upgrade()
        {
            listing::say(
                &win,
                &format!("Couldn't open with {}: {err}", app.name()),
                None,
            );
        }
    });
}

/// Open With → Other App…: any app, with a box to make it the one that opens this kind of file
/// from now on.
#[allow(
    deprecated,
    reason = "GTK 4 has no other chooser of the apps for a content type"
)]
fn open_other_app(win: &Window) {
    let selected = win.selected();
    let Some(first) = selected.first() else {
        return;
    };
    if selected.iter().any(|entry| entry.is_dir) {
        return;
    }
    let content_type = first.content_type.clone();
    let same = one_kind(selected.iter().map(|entry| entry.content_type.as_str()));
    let paths: Vec<PathBuf> = selected.into_iter().map(|entry| entry.path).collect();
    let dialog = gtk::AppChooserDialog::for_content_type(
        Some(&win.window),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &content_type,
    );
    let always = gtk::CheckButton::with_label("Always open this kind of file with it");
    if !same {
        // What would "always" mean for a mix of kinds? Only one at a time.
        always.set_sensitive(false);
        always.set_tooltip_text(Some("The selected files aren't all the same kind"));
    }
    always.set_margin_start(12);
    always.set_margin_bottom(12);
    dialog.content_area().append(&always);
    let me = win.me.clone();
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Ok
            && let (Some(app), Some(this)) = (dialog.app_info(), me.upgrade())
        {
            if always.is_active()
                && let Err(err) = app.set_as_default_for_type(&content_type)
            {
                listing::say(&this, &format!("Couldn't make it the default: {err}"), None);
            }
            launch_with(&this, &app, &paths);
        }
        dialog.destroy();
    });
    dialog.present();
}

/// Whether the files are all of one content type (and there is one).
fn one_kind<'a>(types: impl IntoIterator<Item = &'a str>) -> bool {
    let mut types = types.into_iter();
    types
        .next()
        .is_some_and(|first| types.all(|kind| kind == first))
}

/// A terminal app that can be started: its desktop id, whether its entry lists it as a terminal
/// emulator, and its program.
struct Terminal {
    id: String,
    emulator: bool,
    program: PathBuf,
}

/// Ours, when it is installed.
const OURS: &str = "org.autark.Terminal.desktop";

impl Terminal {
    /// One that can be started with a folder to work in: a Flatpak's program is `flatpak`, which
    /// would be run with the wrong arguments and in the sandbox's own view of the folder.
    fn runnable(&self) -> bool {
        self.program
            .file_name()
            .is_some_and(|name| name != "flatpak")
    }
}

/// The terminal to start: ours if it is installed, else the first terminal emulator.
fn pick_terminal(apps: &[Terminal]) -> Option<&Terminal> {
    let mut usable = apps.iter().filter(|app| app.runnable());
    usable
        .clone()
        .find(|app| app.id == OURS)
        .or_else(|| usable.find(|app| app.emulator))
}

fn terminals() -> Vec<Terminal> {
    gio::AppInfo::all().iter().filter_map(terminal_of).collect()
}

fn terminal_of(app: &gio::AppInfo) -> Option<Terminal> {
    let desktop = app.downcast_ref::<gio_unix::DesktopAppInfo>()?;
    // An entry with no Exec line has no program, and asking for it aborts the whole app.
    app.commandline()?;
    let categories = desktop.categories().unwrap_or_default();
    Some(Terminal {
        id: app.id()?.to_string(),
        emulator: categories.split(';').any(|name| name == "TerminalEmulator"),
        program: app.executable(),
    })
}

/// The command that opens `terminal` in `folder`, on the graphics card or off it.
fn terminal_command(terminal: &Terminal, folder: &Path, card: bool) -> std::process::Command {
    let mut request = autark_common::launch::Request::program([&terminal.program]);
    // Ours takes the folder to open in; any other starts in the directory it is run in.
    if terminal
        .program
        .file_name()
        .is_some_and(|name| name == "autark-terminal")
    {
        request.argv.push(folder.into());
    }
    autark_common::graphics::prepare(&mut request, card);
    let mut command = std::process::Command::new(&request.argv[0]);
    command
        .args(&request.argv[1..])
        .env_clear()
        .envs(request.env.unwrap_or_default())
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

/// Open in Terminal: where the selected folder is, or else where the window is.
fn open_terminal(win: &Window) {
    let folder = match win.selected().as_slice() {
        [one] if one.is_dir => Some(one.path.clone()),
        [] => win.folder(),
        _ => None,
    };
    let Some(folder) = folder else { return };
    let apps = terminals();
    let Some(terminal) = pick_terminal(&apps) else {
        listing::say(win, "No terminal app is installed", None);
        return;
    };
    let card = autark_common::graphics::on_card(&terminal.id);
    match terminal_command(terminal, &folder, card).spawn() {
        Ok(mut child) => {
            // Let go of it when it ends, so it doesn't stay a zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => listing::say(win, &format!("Couldn't start the terminal: {err}"), None),
    }
}

/// Copy Path: the full paths of the selection, one to a line, as text.
fn copy_path(win: &Window) {
    let paths: Vec<String> = win
        .selected()
        .iter()
        .map(|entry| entry.path.to_string_lossy().into_owned())
        .collect();
    if paths.is_empty() {
        return;
    }
    WidgetExt::display(&win.window)
        .clipboard()
        .set_text(&paths.join("\n"));
    // What was copied or cut as files is not on the clipboard any more.
    win.app.clipboard.borrow_mut().take();
    listing::say(
        win,
        &match paths.len() {
            1 => "Copied the path".to_owned(),
            n => format!("Copied {n} paths"),
        },
        None,
    );
}

/// Apps that open every selected file, the default first.
fn open_with_menu(selected: &[Entry]) -> Option<gio::Menu> {
    if selected.iter().any(|entry| entry.is_dir) {
        return None;
    }
    let content_type = &selected.first()?.content_type;
    let apps = gio::AppInfo::all_for_type(content_type);
    let listed = gio::Menu::new();
    for app in apps.iter().filter(|app| {
        selected
            .iter()
            .all(|entry| entry.content_type == *content_type)
            || app.supports_files()
    }) {
        let Some(id) = app.id() else { continue };
        let item = gio::MenuItem::new(Some(&app.display_name()), None);
        item.set_action_and_target_value(Some("win.open-with"), Some(&id.to_variant()));
        // Drawn by `app_rows`, so that the app's icon stands beside its name.
        item.set_attribute_value("custom", Some(&format!("app:{id}").to_variant()));
        listed.append_item(&item);
    }
    let menu = gio::Menu::new();
    if listed.n_items() > 0 {
        menu.append_section(None, &listed);
    }
    menu.append_section(
        None,
        &menus::section(&[("Other App…", "win.open-other-app")]),
    );
    Some(menu)
}

/// Gives `popover` the row of each app in `menu`: GTK's own rows show an icon or a name, not both.
pub fn app_rows(popover: &gtk::PopoverMenu, menu: &gio::MenuModel) {
    for n in 0..menu.n_items() {
        for link in ["section", "submenu"] {
            if let Some(inner) = menu.item_link(n, link) {
                app_rows(popover, &inner);
            }
        }
        let text = |name| {
            menu.item_attribute_value(n, name, None)
                .and_then(|value| value.get::<String>())
        };
        let (Some(slot), Some(label), Some(id)) = (text("custom"), text("label"), text("target"))
        else {
            continue;
        };
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let app = gio::AppInfo::all()
            .into_iter()
            .find(|app| app.id().is_some_and(|found| found == id.as_str()));
        if let Some(icon) = app.and_then(|app| app.icon()) {
            let image = gtk::Image::from_gicon(&icon);
            image.set_pixel_size(16);
            line.append(&image);
        }
        line.append(
            &gtk::Label::builder()
                .label(&label)
                .xalign(0.0)
                .hexpand(true)
                .build(),
        );
        let row = gtk::Button::builder()
            .child(&line)
            .action_name("win.open-with")
            .action_target(&id.to_variant())
            .build();
        row.add_css_class("flat");
        row.add_css_class("open-app");
        speak::name(&row, &label);
        let shown = popover.downgrade();
        row.connect_clicked(move |_| {
            if let Some(popover) = shown.upgrade() {
                popover.popdown();
            }
        });
        place(popover.upcast_ref(), &row, &slot);
    }
}

/// Puts `row` in the slot the menu keeps for it. A submenu that opens beside its menu is a popover of its own, and
/// GTK looks for a slot only in the popover it is given.
fn place(widget: &gtk::Widget, row: &gtk::Button, slot: &str) -> bool {
    widget
        .downcast_ref::<gtk::PopoverMenu>()
        .is_some_and(|popover| popover.add_child(row, slot))
        || std::iter::successors(widget.first_child(), |child| child.next_sibling())
            .any(|child| place(&child, row, slot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_app_stands_apart_from_the_apps() {
        let entry = Entry {
            path: "/tmp/a.txt".into(),
            name: "a.txt".to_owned(),
            is_dir: false,
            size: 1,
            modified: None,
            content_type: "text/plain".to_owned(),
            link: false,
            broken: false,
            special: false,
            hidden: false,
            trashed: None,
        };
        let menu = open_with_menu(&[entry]).expect("a menu");
        let last = menu
            .item_link(menu.n_items() - 1, "section")
            .expect("a section of its own");
        assert_eq!(last.n_items(), 1);
        let action = last.item_attribute_value(0, "action", None);
        assert_eq!(
            action.and_then(|action| action.get::<String>()).as_deref(),
            Some("win.open-other-app")
        );
    }

    #[test]
    #[ignore = "needs a display (tests/look/files.sh)"]
    fn an_app_row_is_drawn_inside_the_open_with_submenu() {
        gtk::init().expect("a display");
        let app = gio::MenuItem::new(Some("Viewer"), None);
        app.set_action_and_target_value(Some("win.open-with"), Some(&"viewer".to_variant()));
        app.set_attribute_value("custom", Some(&"app:viewer".to_variant()));
        let apps = gio::Menu::new();
        apps.append_item(&app);
        let menu = gio::Menu::new();
        menu.append_submenu(Some("Open With"), &apps);
        let popover = gtk::PopoverMenu::from_model_full(&menu, gtk::PopoverMenuFlags::NESTED);
        app_rows(&popover, menu.upcast_ref());
        fn drawn(widget: &gtk::Widget) -> bool {
            widget.has_css_class("open-app")
                || std::iter::successors(widget.first_child(), |child| child.next_sibling())
                    .any(|child| drawn(&child))
        }
        assert!(drawn(popover.upcast_ref()));
    }

    fn terminal(id: &str, emulator: bool, program: &str) -> Terminal {
        Terminal {
            id: id.to_owned(),
            emulator,
            program: PathBuf::from(program),
        }
    }

    /// QEMU's entry, as Arch ships it, has no Exec line, and GLib lists it all the same.
    #[test]
    fn an_app_with_no_exec_line_is_no_terminal_and_does_not_stop_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("org.example.NoExec.desktop");
        let entry = "[Desktop Entry]\nType=Application\nName=No Exec\nNoDisplay=true\n";
        std::fs::write(&path, entry).unwrap();
        let app = gio_unix::DesktopAppInfo::from_filename(&path).expect("GLib takes the entry");
        assert!(terminal_of(app.upcast_ref()).is_none());
    }

    #[test]
    fn our_terminal_is_preferred_then_the_first_terminal_emulator() {
        let apps = [
            terminal("editor.desktop", false, "/usr/bin/editor"),
            terminal("xterm.desktop", true, "/usr/bin/xterm"),
            terminal("kitty.desktop", true, "/usr/bin/kitty"),
            terminal(OURS, true, "/usr/bin/autark-terminal"),
        ];
        let program = |apps: &[Terminal]| pick_terminal(apps).map(|app| app.program.clone());
        assert_eq!(
            program(&apps),
            Some(PathBuf::from("/usr/bin/autark-terminal"))
        );
        assert_eq!(program(&apps[..3]), Some(PathBuf::from("/usr/bin/xterm")));
        assert!(pick_terminal(&apps[..1]).is_none());
        assert!(pick_terminal(&[]).is_none());
        // A Flatpak terminal is skipped, even when it is the only emulator, and even if it
        // is ours.
        let flatpak = [
            terminal("org.example.Term.desktop", true, "/usr/bin/flatpak"),
            terminal(OURS, true, "/usr/bin/flatpak"),
            terminal("xterm.desktop", true, "/usr/bin/xterm"),
        ];
        assert_eq!(program(&flatpak), Some(PathBuf::from("/usr/bin/xterm")));
        assert!(pick_terminal(&flatpak[..2]).is_none());
    }

    #[test]
    fn a_terminal_is_opened_on_the_card_or_off_it() {
        let set = |command: &std::process::Command, name: &str| {
            command
                .get_envs()
                .any(|(found, value)| found == name && value.is_some())
        };
        let ours = terminal(OURS, true, "/usr/bin/autark-terminal");
        for card in [false, true] {
            let command = terminal_command(&ours, Path::new("/tmp"), card);
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["/tmp"]);
            assert_eq!(command.get_current_dir(), Some(Path::new("/tmp")));
            // The whole environment is given, so that nothing is inherited past the switch.
            assert!(set(&command, "PATH") && set(&command, "WGPU_POWER_PREF"));
            assert_eq!(set(&command, "__NV_PRIME_RENDER_OFFLOAD"), card);
        }
        let other = terminal("xterm.desktop", true, "/usr/bin/xterm");
        let command = terminal_command(&other, Path::new("/tmp"), false);
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn a_request_opens_at_most_ten_windows_and_says_what_it_left_out() {
        let (kept, dropped) = capped((0..25).collect::<Vec<_>>());
        assert_eq!((kept.len(), dropped), (10, 15));
        assert_eq!(capped(vec![1, 2]), (vec![1, 2], 0));
        assert_eq!(notice(0, &[]), None);
        assert_eq!(
            notice(15, &[]).unwrap(),
            "Opened 10 windows; 15 more weren't opened"
        );
        let sftp = "sftp://host/home/a".to_owned();
        assert!(
            notice(0, std::slice::from_ref(&sftp))
                .unwrap()
                .contains("sftp://host/home/a")
        );
        assert!(
            notice(3, &[sftp.clone(), sftp])
                .unwrap()
                .ends_with("2 locations aren't on this computer, so they can't be shown here")
        );
    }

    #[test]
    fn always_open_with_needs_one_kind_of_file() {
        assert!(one_kind(["text/plain", "text/plain"]));
        assert!(one_kind(["text/plain"]));
        assert!(!one_kind(["text/plain", "image/png"]));
        assert!(!one_kind(std::iter::empty::<&str>()));
    }

    #[test]
    fn a_file_opens_its_folder_with_it_selected_and_a_folder_opens_as_itself() {
        let dir = std::env::temp_dir().join(format!("autark-open-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::fs::write(dir.join("b.txt"), "x").unwrap();
        let (a, b, sub) = (dir.join("a.txt"), dir.join("b.txt"), dir.join("sub"));
        // On the command line: files share their folder's window, a folder is its own.
        assert_eq!(
            places(vec![a.clone(), b.clone(), sub.clone()], false),
            vec![
                (dir.clone(), vec![a.clone(), b.clone()]),
                (sub.clone(), vec![])
            ]
        );
        // Show in Folder: a folder is an item in its parent.
        assert_eq!(
            places(vec![sub.clone(), a.clone()], true),
            vec![(dir.clone(), vec![sub, a])]
        );
        assert!(places(vec![], false).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_desktop_file_names_the_folder_type_and_takes_files() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/autark-files.desktop");
        let text = std::fs::read_to_string(path).expect("the desktop file is there");
        let value = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_else(|| panic!("no {key}"))
        };
        assert!(text.starts_with("[Desktop Entry]\n"));
        assert_eq!(value("Type"), "Application");
        assert_eq!(value("Name"), "Files");
        // The folder type, so `xdg-open folder` lands here.
        assert!(
            value("MimeType")
                .split(';')
                .any(|kind| kind == "inode/directory")
        );
        // %U: files and URIs as arguments, so a path or a URI on the command line is opened.
        assert_eq!(value("Exec"), "autark-files %U");
        assert!(value("Categories").split(';').any(|c| c == "FileManager"));
        assert_ne!(value("Terminal"), "true");
    }
}

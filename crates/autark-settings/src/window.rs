//! The window: the sidebar (search, the panes) and the open pane. A pane is built each time it's opened from
//! another (so it shows what the files and services say now), except the few that follow their service live.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use autark_common::app;
use autark_common::theme::{self, Design, Look, Palette};

use crate::panes::{self, Hit, PANES};
use crate::{icon, ui};

pub struct Shell {
    pub window: gtk::ApplicationWindow,
    nav: Vec<(&'static str, gtk::Button)>,
    browse: gtk::Box,
    results: gtk::Box,
    pages: gtk::Stack,
    /// The open pane's name over its sheet, under Frost.
    heading: gtk::Label,
    /// Config files with a mistake in them, over the open pane.
    problems: gtk::Label,
    search: gtk::SearchEntry,
    /// The sidebar's scrolled list, to bring the open pane's button into view.
    side: gtk::ScrolledWindow,
    /// The first result of the search, which Enter opens.
    first: RefCell<Option<Hit>>,
}

/// How long a row found by search stays marked.
const FLASH: Duration = Duration::from_millis(1600);

/// What marks the row a search result opened on: a wash of the accent that fades out. It is written to outrank the
/// rows' own background, and installed once for the display.
const FLASH_CSS: &str =
    "window.settings .search-flash.search-flash { background-color: alpha(@accent, 0.22); }
window.settings .search-flash { transition: background-color 400ms ease-out; }
window.settings .nav-heading { font-weight: 600; letter-spacing: 0.02em; }";

fn install_flash_css() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.replace(true) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(FLASH_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10,
        );
    }
}

/// The sidebar tile's size: Linen's 24 px gradient squares, Frost's flat 20 px ones.
fn tile_size(frost: bool) -> i32 {
    if frost { 20 } else { 24 }
}

/// Where the window buttons go: from the pane's top right in Linen, from the window's top left as Frost's dots.
/// The margins are top, start and end, as the buttons' own packing wants them.
fn controls_margins(dots: bool) -> (i32, i32, i32) {
    if dots { (14, 8, 0) } else { (10, 0, 12) }
}

/// Whether the look is Frost, whose sidebar tiles are flat and whose window buttons are dots.
fn is_frost(look: &Look) -> bool {
    look.theme.design == Design::Frost
}

impl Shell {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(960)
            .default_height(700)
            .title("Settings")
            .build();
        window.add_css_class("settings");
        // `autark-app` for the shared sheet, and `frost` and `dark` kept in step with the look.
        app::adopt(&window);
        window.add_css_class("app-pane");
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .build();
        search.add_css_class("search");
        search.add_css_class("app-search");
        ui::name(&search, "Search settings");

        // Under Frost's dots the search starts below them.
        let dots_gap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dots_gap.set_size_request(-1, 28);
        let browse = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut nav = Vec::new();
        let mut tiles: Vec<gtk::DrawingArea> = Vec::new();
        for (index, pane) in PANES.iter().enumerate() {
            if let Some(group) = pane.group {
                let heading = gtk::Label::builder()
                    .label(group)
                    .xalign(0.0)
                    .margin_start(10)
                    .margin_top(if index == 0 { 4 } else { 14 })
                    .margin_bottom(2)
                    .build();
                heading.add_css_class("note");
                heading.add_css_class("nav-heading");
                browse.append(&heading);
            }
            let (button, tile) = nav_button(pane);
            tiles.push(tile);
            browse.append(&button);
            nav.push((pane.id, button));
        }
        let results = gtk::Box::new(gtk::Orientation::Vertical, 2);
        results.set_visible(false);

        let lists = gtk::Box::new(gtk::Orientation::Vertical, 0);
        lists.append(&browse);
        lists.append(&results);
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.add_css_class("sidebar");
        side.add_css_class("app-sidebar");
        side.set_size_request(252, -1);
        side.set_hexpand(false);
        side.append(&dots_gap);
        side.append(&search);
        let side_list = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&lists)
            .build();
        side.append(&side_list);

        let pages = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(autark_common::motion::millis(autark_common::motion::FAST))
            .build();
        let problems = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .visible(false)
            .build();
        problems.add_css_class("unavailable");
        problems.add_css_class("error");
        problems.add_css_class("config-problems");
        let open = gtk::Box::new(gtk::Orientation::Vertical, 0);
        open.add_css_class("app-sheet");
        open.set_overflow(gtk::Overflow::Hidden);
        open.append(&problems);
        open.append(&pages);
        // Frost's name of the open pane, on the glass over its sheet; Linen shows the pane's own title.
        let heading = gtk::Label::builder().xalign(0.0).build();
        heading.add_css_class("pane-title");
        heading.add_css_class("pane-head");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&heading);
        column.append(&open);
        let main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        main.append(&side);
        let content = gtk::WindowHandle::builder()
            .child(&column)
            .hexpand(true)
            .build();
        content.add_css_class("content");
        content.add_css_class("app-content");
        main.append(&content);
        // The window buttons float over the window's top: at the pane's top right in Linen, above the pane's own
        // title, and Frost's dots at the sidebar's top left.
        let controls = autark_common::chrome::controls(true);
        controls.set_valign(gtk::Align::Start);
        let over = gtk::Overlay::builder().child(&main).build();
        over.add_overlay(&controls);
        window.set_child(Some(&over));
        let restyle = {
            let (heading, pages) = (heading.clone(), pages.clone());
            move |look: &Look| {
                heading.set_visible(is_frost(look));
                show_titles(pages.upcast_ref(), !is_frost(look));
                dots_gap.set_visible(look.theme.dots());
                let (top, start, end) = controls_margins(look.theme.dots());
                controls.set_margin_top(top);
                controls.set_margin_start(start);
                controls.set_margin_end(end);
                for tile in &tiles {
                    let size = tile_size(is_frost(look));
                    tile.set_content_width(size);
                    tile.set_content_height(size);
                    tile.queue_draw();
                }
            }
        };
        restyle(&theme::look());
        theme::on_change(restyle);
        install_flash_css();

        let shell = Rc::new(Self {
            window,
            nav,
            browse,
            results,
            pages,
            heading,
            problems,
            search,
            side: side_list,
            first: RefCell::new(None),
        });
        // Whatever is pending is saved before the window goes: a slider moved or a snippet typed just before.
        shell.window.connect_close_request(|_| {
            ui::flush_pending();
            glib::Propagation::Proceed
        });
        // A file fixed by hand while Settings is open, or broken, shows when the window is next used.
        shell.window.connect_is_active_notify({
            let shell = Rc::downgrade(&shell);
            move |window| {
                if let Some(shell) = shell.upgrade()
                    && window.is_active()
                {
                    shell.check_files();
                }
            }
        });
        // `win.show-pane` with a pane's id opens it, for a pane that points at another (Network at Wi-Fi).
        let open = gio::SimpleAction::new("show-pane", Some(glib::VariantTy::STRING));
        open.connect_activate({
            let shell = Rc::downgrade(&shell);
            move |_, id| {
                if let (Some(shell), Some(id)) =
                    (shell.upgrade(), id.and_then(|id| id.get::<String>()))
                {
                    shell.show(&id);
                }
            }
        });
        shell.window.add_action(&open);
        for (id, button) in &shell.nav {
            let (shell, id) = (Rc::downgrade(&shell), *id);
            button.connect_clicked(move |_| {
                if let Some(shell) = shell.upgrade() {
                    shell.show(id);
                }
            });
        }
        shell.search.connect_search_changed({
            let shell = Rc::downgrade(&shell);
            move |_| {
                if let Some(shell) = shell.upgrade() {
                    shell.searched();
                }
            }
        });
        shell.search.connect_activate({
            let shell = Rc::downgrade(&shell);
            move |_| {
                if let Some(shell) = shell.upgrade()
                    && let Some(hit) = *shell.first.borrow()
                {
                    shell.show_hit(&hit);
                }
            }
        });
        shell
            .search
            .connect_stop_search(|search| search.set_text(""));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let shell = Rc::downgrade(&shell);
            move |_, key, _, modifiers| {
                let Some(shell) = shell.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if key == gdk::Key::f && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                    shell.search.grab_focus();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::w && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                    shell.window.close();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        });
        shell.window.add_controller(keys);
        shell
    }

    /// Says which config files have a mistake in them, over every pane, so a typo is never silently read as
    /// "nothing set".
    fn check_files(&self) {
        let problems = crate::config::problems();
        self.problems.set_visible(!problems.is_empty());
        self.problems.set_label(&problems.join("\n"));
    }

    /// Opens a pane, built afresh when it comes from another pane (S22): what was changed elsewhere meanwhile
    /// (another pane, the keys, a file by hand) shows, and a service that was down when it first opened is tried
    /// again. Saves still waiting are put through first, so the new page reads them.
    pub fn show(&self, id: &str) {
        self.open(id);
    }

    /// Opens a search result: its pane, scrolled to the row it names, which flashes.
    fn show_hit(&self, hit: &Hit) {
        if let Some(page) = self.open(hit.pane)
            && let Some(row) = hit.row
        {
            bring_up_row(&page, row);
        }
    }

    fn open(&self, id: &str) -> Option<gtk::Widget> {
        let pane = panes::find(id)?;
        self.check_files();
        let open_now = self
            .pages
            .visible_child_name()
            .is_some_and(|name| name == pane.id);
        if !open_now {
            ui::flush_pending();
            if panes::rebuilds_on_show(pane.id)
                && let Some(old) = self.pages.child_by_name(pane.id)
            {
                self.pages.remove(&old);
            }
        }
        if self.pages.child_by_name(pane.id).is_none() {
            let page = panes::build(pane.id);
            show_titles(&page, !is_frost(&theme::look()));
            self.pages.add_named(&page, Some(pane.id));
        }
        self.heading.set_label(pane.label);
        self.pages.set_visible_child_name(pane.id);
        for (other, button) in &self.nav {
            if *other == pane.id {
                button.add_css_class("current");
                reveal(&self.side, button);
            } else {
                button.remove_css_class("current");
            }
        }
        if !self.search.text().is_empty() {
            self.search.set_text("");
        }
        self.pages.child_by_name(pane.id)
    }

    fn searched(self: &Rc<Self>) {
        let query = self.search.text().trim().to_owned();
        ui::clear(&self.results);
        *self.first.borrow_mut() = None;
        self.browse.set_visible(query.is_empty());
        self.results.set_visible(!query.is_empty());
        if query.is_empty() {
            return;
        }
        let found = panes::search(&query);
        let note = found.is_empty().then_some("No settings match.");
        self.list(&found, note);
    }

    fn list(self: &Rc<Self>, found: &[Hit], note: Option<&str>) {
        *self.first.borrow_mut() = found.first().copied();
        for (index, hit) in found.iter().enumerate() {
            let content = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let name = gtk::Label::builder().label(hit.label).xalign(0.0).build();
            content.append(&name);
            // A setting says which pane it's in; a pane says which group.
            let where_ = gtk::Label::builder()
                .label(if hit.row.is_some() {
                    panes::find(hit.pane).map_or("", |pane| pane.label)
                } else {
                    panes::group_of(hit.pane)
                })
                .xalign(0.0)
                .build();
            where_.add_css_class("pane-name");
            content.append(&where_);
            let button = gtk::Button::builder().child(&content).build();
            button.add_css_class("result");
            if index == 0 {
                button.add_css_class("first");
            }
            let (shell, hit) = (Rc::downgrade(self), *hit);
            button.connect_clicked(move |_| {
                if let Some(shell) = shell.upgrade() {
                    shell.show_hit(&hit);
                }
            });
            self.results.append(&button);
        }
        if let Some(note) = note {
            let label = gtk::Label::builder()
                .label(note)
                .xalign(0.0)
                .wrap(true)
                .build();
            label.add_css_class("search-note");
            self.results.append(&label);
        }
    }
}

/// Shows or hides the titles of the pages under `widget`, with their column when it holds nothing else: under Frost
/// the open pane's name is over the sheet instead.
fn show_titles(widget: &gtk::Widget, shown: bool) {
    if widget.has_css_class("pane-title") {
        widget.set_visible(shown);
        if let Some(column) = widget.parent()
            && column.first_child() == column.last_child()
        {
            column.set_visible(shown);
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        show_titles(&next, shown);
        child = next.next_sibling();
    }
}

/// How many frames to wait for a page to be laid out (or, for a pane that fills in from a service, to have the row)
/// before giving up: about a second and a half.
const FRAMES: u32 = 90;

/// Scrolls the sidebar's list so that `button` is whole in it, once the list has been laid out: opened from the
/// command line, from search or from another pane, the open pane is never hidden below the fold (V5).
fn reveal(side: &gtk::ScrolledWindow, button: &gtk::Button) {
    let side = side.clone();
    let (frames, steady) = (Cell::new(0), Cell::new(0));
    button.add_tick_callback(move |button, _| {
        frames.set(frames.get() + 1);
        // Once it is in view it is watched for a few frames more, in case the window's first layout or focus moves
        // the list back; only then is it left to the user.
        if let Some(wanted) = scroll_target(&side, button, 8.0) {
            let adjustment = side.vadjustment();
            if (adjustment.value() - wanted).abs() > 0.5 {
                adjustment.set_value(wanted);
                steady.set(0);
            } else {
                steady.set(steady.get() + 1);
            }
            if steady.get() >= 15 {
                return glib::ControlFlow::Break;
            }
        }
        if frames.get() > FRAMES {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// The scrolled window's content, under its viewport.
fn content_of(scrolled: &gtk::ScrolledWindow) -> Option<gtk::Widget> {
    scrolled
        .child()
        .and_then(|view| view.downcast::<gtk::Viewport>().ok())
        .and_then(|view| view.child())
}

/// The scroll value that puts `widget` whole in view with `pad` px around it (the least move from where it is), or
/// none while the page has not been laid out far enough to tell.
fn scroll_target(
    scrolled: &gtk::ScrolledWindow,
    widget: &impl IsA<gtk::Widget>,
    pad: f64,
) -> Option<f64> {
    let content = content_of(scrolled)?;
    let adjustment = scrolled.vadjustment();
    let height = f64::from(widget.height());
    if height <= 0.0 || adjustment.page_size() <= 0.0 || !widget.is_mapped() {
        return None;
    }
    let top = widget
        .compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0))?
        .y() as f64;
    // The content must have grown to hold it, or the value would be cut short.
    if adjustment.upper() < top + height {
        return None;
    }
    let (value, page) = (adjustment.value(), adjustment.page_size());
    Some(if top - pad < value {
        top - pad
    } else if top + height + pad > value + page {
        top + height + pad - page
    } else {
        value
    })
}

/// The row of a pane that a search result means: the label that best fits the words of `row`, and the row it's in.
fn find_row(page: &gtk::Widget, row: &str) -> Option<gtk::Widget> {
    let asked = panes::plain_words(row).join(" ");
    let mut best: Option<(u8, gtk::Widget)> = None;
    let mut labels = Vec::new();
    collect_labels(page, &mut labels);
    for label in labels {
        let text = panes::plain_words(&label.text()).join(" ");
        if text.is_empty() {
            continue;
        }
        // A row's own name beats a note that mentions it, and the whole name beats part of it.
        let named = label.has_css_class("row-label") || label.has_css_class("section-heading");
        let score = match (text == asked, text.contains(&asked), named) {
            (true, _, true) => 6,
            (_, true, true) => 5,
            (true, _, false) => 3,
            (_, true, false) => 1,
            _ => continue,
        };
        if best.as_ref().is_none_or(|(seen, _)| score > *seen) {
            best = Some((score, label.upcast()));
        }
    }
    let label = best?.1;
    // The row it's in, else its section's heading line, else the label itself.
    let row = std::iter::successors(Some(label.clone()), |widget| widget.parent())
        .take_while(|widget| widget != page)
        .find(|widget| widget.has_css_class("row") || widget.has_css_class("app-row"));
    Some(row.unwrap_or(label))
}

fn collect_labels(widget: &gtk::Widget, found: &mut Vec<gtk::Label>) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        found.push(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        collect_labels(&next, found);
        child = next.next_sibling();
    }
}

/// Finds the row in a pane just opened, scrolls the pane to it and flashes it. A pane that fills in from a service
/// may not have the row yet, so it is looked for on each frame for a while; none found, the pane stays at its top.
fn bring_up_row(page: &gtk::Widget, row: &'static str) {
    let Some(scrolled) = page
        .downcast_ref::<gtk::ScrolledWindow>()
        .cloned()
        .or_else(|| {
            page.ancestor(gtk::ScrolledWindow::static_type())
                .and_downcast()
        })
    else {
        return;
    };
    let frames = Cell::new(0);
    let page_widget = page.clone();
    page.add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        if let Some(target) = find_row(&page_widget, row)
            && let Some(wanted) = scroll_target(&scrolled, &target, 24.0)
        {
            scrolled.vadjustment().set_value(wanted);
            flash(&target);
            return glib::ControlFlow::Break;
        }
        if frames.get() > FRAMES {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// Marks `target` for a moment.
fn flash(target: &gtk::Widget) {
    target.add_css_class("search-flash");
    let target = target.downgrade();
    glib::timeout_add_local_once(FLASH, move || {
        if let Some(target) = target.upgrade() {
            target.remove_css_class("search-flash");
        }
    });
}

/// A pane's sidebar row, and its tile so the look can resize it.
fn nav_button(pane: &'static panes::Pane) -> (gtk::Button, gtk::DrawingArea) {
    let tile = gtk::DrawingArea::builder()
        .content_width(24)
        .content_height(24)
        .valign(gtk::Align::Center)
        .build();
    tile.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        let look = theme::look();
        if is_frost(&look) {
            draw_flat_tile(cr, width, height, pane, &look.palette);
            return;
        }
        rounded(cr, 0.0, 0.0, width, height, 6.0);
        let gradient = gtk::cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
        let (top, bottom) = (rgba(pane.tile.0), rgba(pane.tile.1));
        gradient.add_color_stop_rgb(0.0, top.red().into(), top.green().into(), top.blue().into());
        gradient.add_color_stop_rgb(
            1.0,
            bottom.red().into(),
            bottom.green().into(),
            bottom.blue().into(),
        );
        cr.set_source(&gradient).ok();
        cr.fill().ok();
        // The inset highlight along the top.
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
        cr.rectangle(3.0, 0.0, width - 6.0, 1.0);
        cr.fill().ok();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.translate((width - 14.0) / 2.0, (height - 14.0) / 2.0);
        icon::stroke(cr, pane.glyph, 14.0);
    });
    theme::redraw_on_change(&tile);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.append(&tile);
    content.append(
        &gtk::Label::builder()
            .label(pane.label)
            .xalign(0.0)
            .hexpand(true)
            .build(),
    );
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("nav");
    (button, tile)
}

/// Frost's tile: a flat rounded square in the pane's system colour with a white glyph.
/// No pane has the yellow tile, so none needs a dark one.
fn draw_flat_tile(
    cr: &gtk::cairo::Context,
    width: f64,
    height: f64,
    pane: &panes::Pane,
    palette: &Palette,
) {
    rounded(cr, 0.0, 0.0, width, height, 5.0);
    theme::set_source(cr, sys_colour(palette, pane.tile), 1.0);
    cr.fill().ok();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.translate((width - 12.0) / 2.0, (height - 12.0) / 2.0);
    icon::stroke(cr, pane.glyph, 12.0);
}

/// The Frost system colour (`sys_*`) a pane's Linen tile stands for.
pub fn sys_colour<'a>(palette: &'a Palette, tile: (&str, &str)) -> &'a str {
    match tile.0 {
        "#6AB0FF" => &palette.sys_blue,
        "#FF7A96" => &palette.sys_pink,
        "#4FD8E6" => &palette.sys_cyan,
        "#FF8F7A" => &palette.sys_red,
        "#FFBE5C" => &palette.sys_orange,
        "#A88BFF" => &palette.sys_purple,
        "#5EDC94" => &palette.sys_green,
        "#7FB89A" => &palette.sys_teal,
        _ => &palette.sys_gray,
    }
}

fn rgba(hex: &str) -> gdk::RGBA {
    gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLACK)
}

pub fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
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
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the main loop for `ms`.
    fn spin(ms: u64) {
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
    }

    /// Runs the main loop until `done` holds, for `ms` at most; whether it did.
    fn until(ms: u64, done: impl Fn() -> bool) -> bool {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        while !done() {
            if std::time::Instant::now() >= end {
                return false;
            }
            context.iteration(false);
        }
        true
    }

    /// A popup of Frost's is the shared sheet's menu glass: Settings fills popovers for Linen only.
    #[test]
    fn settings_fills_its_popovers_under_linen_only() {
        let mut rest = include_str!("settings.css");
        let mut plain = String::new();
        while let Some(at) = rest.find("/*") {
            plain.push_str(&rest[..at]);
            rest = rest[at..].split_once("*/").map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        let mut filled = 0;
        for (selectors, body) in plain.split('}').filter_map(|rule| rule.split_once('{')) {
            if !body.contains("background") {
                continue;
            }
            for selector in selectors.split(',').map(str::trim) {
                if selector.contains("popover") && selector.contains("> contents") {
                    assert!(
                        selector.starts_with("window.settings:not(.frost) "),
                        "{selector}"
                    );
                    filled += 1;
                }
            }
        }
        assert!(filled > 0, "Linen's popups are still filled");
    }

    /// A page of rows, `names` in order, each followed by room to scroll.
    fn rows_page(names: &[&str]) -> (gtk::ScrolledWindow, gtk::Box) {
        let (page, column) = ui::page();
        let group = ui::group();
        for name in names {
            group.append(&ui::row(name, Some("a note"), &gtk::Switch::new()));
            let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
            filler.set_size_request(10, 150);
            group.append(&filler);
        }
        column.append(&group);
        (page, column)
    }

    /// S37: a search result brings its row up and flashes it.
    #[test]
    #[ignore = "needs a display"]
    fn a_result_scrolls_to_its_row_and_flashes_it() {
        gtk::init().expect("a display");
        let (page, column) = rows_page(&[
            "First",
            "Second",
            "Third",
            "Fourth",
            "Fifth",
            "Sixth",
            "Seventh",
            "Dark mode",
        ]);
        let holder = gtk::Window::new();
        holder.set_default_size(600, 400);
        holder.set_child(Some(&page));
        holder.present();
        spin(200);
        let adjustment = page.vadjustment();
        assert_eq!(adjustment.value(), 0.0);
        let row = find_row(page.upcast_ref(), "Dark mode").expect("the row");
        assert!(row.has_css_class("row"), "the row, not its label");
        assert!(row.is_ancestor(&column));
        bring_up_row(page.upcast_ref(), "Dark mode");
        until(3000, || {
            adjustment.value() > 0.0 && row.has_css_class("search-flash")
        });
        assert!(
            adjustment.value() > 0.0,
            "scrolled to {}",
            adjustment.value()
        );
        assert!(row.has_css_class("search-flash"), "flashing");
        let y = row
            .compute_point(&page, &gtk::graphene::Point::new(0.0, 0.0))
            .expect("point")
            .y();
        assert!(
            y >= 0.0 && y + row.height() as f32 <= 400.0,
            "in view at {y}"
        );
        spin(FLASH.as_millis() as u64 + 300);
        assert!(!row.has_css_class("search-flash"), "and stops");
        // A row that is not there leaves the page where it is.
        let before = adjustment.value();
        assert!(find_row(page.upcast_ref(), "No such setting").is_none());
        assert_eq!(adjustment.value(), before);
        holder.close();
    }

    /// The row's own name beats a note that mentions it.
    #[test]
    #[ignore = "needs a display"]
    fn a_row_name_beats_a_note_that_mentions_it() {
        gtk::init().expect("a display");
        let (page, column) = ui::page();
        let group = ui::group();
        group.append(&ui::row(
            "Something else",
            Some("Turns on dark mode at night"),
            &gtk::Switch::new(),
        ));
        group.append(&ui::row("Dark mode", None, &gtk::Switch::new()));
        column.append(&group);
        let row = find_row(page.upcast_ref(), "dark mode").expect("a row");
        assert_eq!(
            row.first_child()
                .and_then(|text| text.first_child())
                .and_downcast::<gtk::Label>()
                .map(|label| label.text())
                .as_deref(),
            Some("Dark mode")
        );
    }

    /// Every widget under `root`, itself first.
    fn all(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn colour_is(widget: &gtk::Widget, hex: &str) -> bool {
        let (got, want) = (widget.color(), gdk::RGBA::parse(hex).unwrap());
        [
            (got.red(), want.red()),
            (got.green(), want.green()),
            (got.blue(), want.blue()),
            (got.alpha(), want.alpha()),
        ]
        .iter()
        .all(|(got, want)| (got - want).abs() < 0.01)
    }

    /// The colour `widget` is drawn in, `x` px in from its left edge and half-way down.
    fn drawn_at(widget: &gtk::Widget, x: usize) -> [u8; 3] {
        // Its own size, padding included: `width()` is the content's, and would scale the picture.
        let paintable = gtk::WidgetPaintable::new(Some(widget));
        let width = paintable.intrinsic_width() as usize;
        let height = paintable.intrinsic_height() as usize;
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width as f64, height as f64);
        let texture = widget
            .native()
            .and_then(|native| native.renderer())
            .expect("a renderer")
            .render_texture(
                snapshot.to_node().expect("something drawn"),
                Some(&gtk::graphene::Rect::new(
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                )),
            );
        let mut pixels = vec![0; width * height * 4];
        texture.download(&mut pixels, width * 4);
        let at = (height / 2 * width + x) * 4;
        // Blue first.
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    }

    fn near(got: [u8; 3], hex: &str) -> bool {
        let want = gtk::gdk::RGBA::parse(hex).unwrap();
        [want.red(), want.green(), want.blue()]
            .iter()
            .zip(got)
            .all(|(want, got)| (want * 255.0 - f32::from(got)).abs() < 3.0)
    }

    /// Frost's window is one pane: the sidebar and the open pane's title on the glass, the pane on the sheet. Run like
    /// `the_open_pane_is_in_view_and_panes_are_built_again`.
    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn frosts_window_is_one_pane_with_the_pane_on_a_sheet() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        let config = std::path::Path::new(&home).join(".config/autark");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("theme.toml"),
            "look = \"frost\"\ntheme = \"light\"\n",
        )
        .unwrap();
        gtk::init().expect("a display");
        crate::load_css();
        let app = gtk::Application::builder()
            .application_id("org.autark.SettingsTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("register");
        let shell = Shell::new(&app);
        shell.window.set_default_size(960, 700);
        shell.window.present();
        shell.show("appearance");
        spin(600);
        assert!(shell.window.has_css_class("app-pane"));

        let widgets = all(shell.window.upcast_ref());
        let sheet = widgets
            .iter()
            .find(|widget| widget.has_css_class("app-sheet"))
            .expect("a sheet");
        assert_eq!(
            sheet.overflow(),
            gtk::Overflow::Hidden,
            "the pane keeps to the corners"
        );
        assert!(shell.pages.is_ancestor(sheet));
        assert!(!shell.side.is_ancestor(sheet));
        // The pane's name is on the glass over the sheet, once.
        let titles = || -> Vec<(String, bool)> {
            all(shell.window.upcast_ref())
                .iter()
                .filter(|widget| widget.has_css_class("pane-title") && widget.is_mapped())
                .filter_map(|widget| {
                    let label = widget.downcast_ref::<gtk::Label>()?;
                    Some((label.text().to_string(), widget.is_ancestor(sheet)))
                })
                .collect()
        };
        assert_eq!(titles(), [("Appearance".to_owned(), false)]);
        shell.show("dock");
        spin(600);
        assert_eq!(titles(), [("Desktop & Dock".to_owned(), false)]);
        // A title with nothing under it leaves no gap in the pane; one with a note keeps the note.
        let title_column = |pane: &str| {
            let page = shell.pages.child_by_name(pane).expect(pane);
            all(&page)
                .into_iter()
                .find(|widget| widget.has_css_class("pane-title"))
                .and_then(|title| title.parent())
                .expect("a title")
        };
        assert!(!title_column("dock").is_visible());
        shell.show("terminal");
        spin(600);
        assert!(title_column("terminal").is_visible());
        shell.show("dock");
        spin(600);

        // What is on the glass is in the main ink, or on the accent where picked: never a grey. With the groups'
        // headings, then with a search's results, then with none.
        let inks = |expected: &str| {
            let look = theme::look();
            let palette = &look.palette;
            let mut checked = Vec::new();
            for widget in all(shell.window.upcast_ref()) {
                let Some(label) = widget.downcast_ref::<gtk::Label>() else {
                    continue;
                };
                if !widget.is_mapped()
                    || widget.is_ancestor(sheet)
                    || widget.ancestor(gtk::SearchEntry::static_type()).is_some()
                {
                    continue;
                }
                let picked = std::iter::successors(Some(widget.clone()), |w| w.parent())
                    .any(|w| w.has_css_class("current"));
                let want = if picked {
                    &palette.on_accent
                } else {
                    &palette.text
                };
                assert!(
                    colour_is(&widget, want),
                    "{:?} is {}, not {want}",
                    label.text(),
                    widget.color()
                );
                checked.push(label.text().to_string());
            }
            assert!(
                checked.iter().any(|seen| seen == expected),
                "{expected}: {checked:?}"
            );
        };
        inks("System");
        shell.search.set_text("dark");
        spin(600);
        inks("Appearance");
        shell.search.set_text("qqqqqq");
        spin(600);
        inks("No settings match.");
        shell.search.set_text("");
        spin(600);

        // The pane's name is level with the window buttons.
        let middle = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(&shell.window).expect("a place");
            bounds.y() + bounds.height() / 2.0
        };
        let buttons = all(shell.window.upcast_ref())
            .into_iter()
            .find(|widget| widget.css_name() == "windowcontrols" && widget.is_mapped())
            .expect("window buttons");
        let name = shell.heading.upcast_ref::<gtk::Widget>();
        assert!(
            (middle(name) - middle(&buttons)).abs() <= 1.0,
            "the name at {}, the buttons at {}",
            middle(name),
            middle(&buttons)
        );

        // The picked pane is filled with the accent, so the keyboard's ring on it is inset, in the ink that reads there.
        let look = theme::look();
        let palette = &look.palette;
        let picked = all(shell.window.upcast_ref())
            .into_iter()
            .find(|widget| widget.has_css_class("nav") && widget.has_css_class("current"))
            .expect("the picked pane");
        picked.grab_focus();
        gtk::prelude::GtkWindowExt::set_focus_visible(&shell.window, true);
        spin(600);
        assert!(
            picked
                .state_flags()
                .contains(gtk::StateFlags::FOCUS_VISIBLE)
        );
        assert!(near(drawn_at(&picked, 0), &palette.accent), "its edge");
        assert!(
            near(drawn_at(&picked, 3), &palette.on_accent),
            "its ring is {:?}, not {}",
            drawn_at(&picked, 3),
            palette.on_accent
        );

        // Linen keeps its window: no title over the pane, the pane's own shown.
        shell.search.set_text("");
        std::fs::write(
            config.join("theme.toml"),
            "look = \"linen\"\ntheme = \"light\"\n",
        )
        .unwrap();
        until(5000, || !shell.window.has_css_class("frost"));
        spin(300);
        assert_eq!(titles(), [("Desktop & Dock".to_owned(), true)]);
        shell.window.close();
    }

    /// V5 and S22 in the real window: the open pane is in view in the sidebar, and a pane opened from another is
    /// built again. Run like `every_pane_fits_the_window_at_both_text_sizes` (a throwaway HOME, a private session bus,
    /// no system bus, a display of its own).
    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn the_open_pane_is_in_view_and_panes_are_built_again() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        gtk::init().expect("a display");
        crate::load_css();
        let app = gtk::Application::builder()
            .application_id("org.autark.SettingsTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).expect("register");
        let shell = Shell::new(&app);
        shell.window.set_default_size(960, 420);
        shell.window.present();
        shell.show("about");
        let adjustment = shell.side.vadjustment();
        // The list is laid out and scrolled within a few frames; wait for that, not for a fixed time.
        until(3000, || adjustment.value() > 0.0);
        assert!(
            adjustment.value() > 0.0,
            "the list is at its top: {}",
            adjustment.value()
        );
        let button = &shell
            .nav
            .iter()
            .find(|(id, _)| *id == "about")
            .expect("about")
            .1;
        let content = content_of(&shell.side).expect("content");
        let top = f64::from(
            button
                .compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0))
                .expect("point")
                .y(),
        );
        assert!(
            top >= adjustment.value()
                && top + f64::from(button.height()) <= adjustment.value() + adjustment.page_size(),
            "About is whole in the sidebar"
        );
        assert!(button.has_css_class("current"));

        // Opened from another pane, a pane is a new page; opened where it is, it is kept.
        shell.show("keyboard");
        let first = shell.pages.child_by_name("keyboard").expect("keyboard");
        shell.show("keyboard");
        assert_eq!(
            shell.pages.child_by_name("keyboard"),
            Some(first.clone()),
            "kept where it is"
        );
        shell.show("users");
        shell.show("keyboard");
        assert_ne!(
            shell.pages.child_by_name("keyboard"),
            Some(first),
            "built again"
        );
        // The ones that follow their service are kept.
        shell.show("sound");
        let sound = shell.pages.child_by_name("sound").expect("sound");
        shell.show("users");
        shell.show("sound");
        assert_eq!(shell.pages.child_by_name("sound"), Some(sound));
        for (id, _) in panes::KEPT {
            let id: &str = id;
            shell.show("users");
            shell.show(id);
            let kept = shell.pages.child_by_name(id);
            shell.show("users");
            shell.show(id);
            assert_eq!(shell.pages.child_by_name(id), kept, "{id} is kept");
        }

        // A result opens Users at its row.
        shell.show_hit(&Hit {
            label: "Administrator",
            pane: "users",
            row: Some("Administrator"),
        });
        assert_eq!(shell.pages.visible_child_name().as_deref(), Some("users"));
        shell.window.close();
    }
    /// Every label in the search index finds a row (or a heading) in its pane, so a result never just opens the top.
    /// Same harness as `every_pane_fits_the_window_at_both_text_sizes` (a throwaway HOME, a private session bus, no
    /// system bus, a display of its own). Services are not there, so a row that only a service fills in shows up as not
    /// found: those go in `NEEDS_A_SERVICE`, anything else is a label to fix in `INDEX` or a row to name. Rows that
    /// follow Wayfire's plugins are asked for in the throwaway HOME's `wayfire.ini`.
    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn every_index_label_finds_a_row_in_its_pane() {
        const NEEDS_A_SERVICE: &[&str] = &[
            // iwd lists the networks, and the device the hidden one is joined with.
            "Known networks",
            "Join a hidden network",
            // networkctl (systemd-networkd) lists the links; without it the pane stops before DNS.
            "Wired",
            "IP address",
            "Encrypted DNS",
            // BlueZ: the adapter and what's near it.
            "Nearby",
            // autark-displays: the displays and what each can do.
            "Resolution",
            "Refresh rate",
            "Scale",
            "Brightness",
            "Rotation",
            // UPower: the battery.
            "Battery health",
        ];
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        // The grid plugin's rows are there only when Wayfire has it on.
        let ini = crate::wayfire::ini_path();
        assert!(ini.starts_with("/tmp"), "not the real {}", ini.display());
        std::fs::create_dir_all(ini.parent().expect("a folder")).expect("the config folder");
        std::fs::write(&ini, "[core]\nplugins = grid\n").expect("wayfire.ini");
        gtk::init().expect("a display");
        crate::load_css();
        let mut missing = Vec::new();
        for pane in PANES {
            let page = panes::build(pane.id);
            let holder = gtk::Window::new();
            holder.set_default_size(960 - 252, 700);
            holder.set_child(Some(&page));
            holder.present();
            until(1000, || page.is_mapped() && page.height() > 0);
            spin(200);
            for (label, id) in panes::INDEX.iter().filter(|(_, id)| *id == pane.id) {
                if find_row(&page, label).is_none() && !NEEDS_A_SERVICE.contains(label) {
                    missing.push(format!("{id}: {label}"));
                }
            }
            holder.close();
        }
        for label in NEEDS_A_SERVICE {
            assert!(
                panes::INDEX.iter().any(|(indexed, _)| indexed == label),
                "{label} isn't in INDEX any more"
            );
        }
        println!("no row found for: {missing:#?}");
        assert!(missing.is_empty(), "no row found for: {missing:?}");
    }
}

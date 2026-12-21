//! The window: the sidebar (search, the panes) and the open pane. Panes are built the first
//! time they're opened and kept, each keeping itself current.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use autark_common::app;
use autark_common::theme::{self, Design, Look, Palette};

use crate::panes::{self, INDEX, PANES};
use crate::{bus, config, icon, ui};

#[zbus::proxy(
    interface = "org.autark.AI1",
    default_service = "org.autark.AI1",
    default_path = "/org/autark/AI1"
)]
trait Ai {
    fn rank_for(&self, source: &str, query: &str, items: Vec<String>) -> zbus::Result<Vec<f64>>;
}

pub struct Shell {
    pub window: gtk::ApplicationWindow,
    nav: Vec<(&'static str, gtk::Button)>,
    browse: gtk::Box,
    results: gtk::Box,
    pages: gtk::Stack,
    search: gtk::SearchEntry,
    /// Bumped with each search, so a slow answer to an old one is dropped.
    searches: Cell<u32>,
    debounce: ui::Debounce,
    first: RefCell<Option<&'static str>>,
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
            .default_width(1104)
            .default_height(700)
            .title("Settings")
            .build();
        window.add_css_class("settings");
        // `autark-app` for the shared sheet, and `frost` and `dark` kept in step with the look.
        app::adopt(&window);
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .build();
        search.add_css_class("search");
        search.add_css_class("app-search");

        // Under Frost's dots the search starts below them.
        let dots_gap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dots_gap.set_size_request(-1, 28);
        let browse = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut nav = Vec::new();
        let mut tiles: Vec<gtk::DrawingArea> = Vec::new();
        for pane in PANES {
            if pane.gap {
                let gap = gtk::Box::new(gtk::Orientation::Vertical, 0);
                gap.set_size_request(-1, 10);
                browse.append(&gap);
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
        side.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&lists)
                .build(),
        );

        let pages = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(autark_common::motion::millis(autark_common::motion::FAST))
            .build();
        let main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        main.append(&side);
        let content = gtk::WindowHandle::builder()
            .child(&pages)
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
            move |look: &Look| {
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

        let shell = Rc::new(Self {
            window,
            nav,
            browse,
            results,
            pages,
            search,
            searches: Cell::new(0),
            debounce: ui::Debounce::default(),
            first: RefCell::new(None),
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
                    && let Some(id) = *shell.first.borrow()
                {
                    shell.show(id);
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

    /// Opens a pane, building it the first time.
    pub fn show(&self, id: &str) {
        let Some(pane) = panes::find(id) else { return };
        if self.pages.child_by_name(pane.id).is_none() {
            self.pages.add_named(&panes::build(pane.id), Some(pane.id));
        }
        self.pages.set_visible_child_name(pane.id);
        for (other, button) in &self.nav {
            if *other == pane.id {
                button.add_css_class("current");
            } else {
                button.remove_css_class("current");
            }
        }
        if !self.search.text().is_empty() {
            self.search.set_text("");
        }
    }

    fn searched(self: &Rc<Self>) {
        let query = self.search.text().trim().to_lowercase();
        self.searches.set(self.searches.get() + 1);
        ui::clear(&self.results);
        *self.first.borrow_mut() = None;
        self.browse.set_visible(query.is_empty());
        self.results.set_visible(!query.is_empty());
        if query.is_empty() {
            return;
        }
        let found: Vec<(&str, &str)> = INDEX
            .iter()
            .filter(|(label, _)| label.to_lowercase().contains(&query))
            .copied()
            .collect();
        if !found.is_empty() {
            self.list(&found, None);
            return;
        }
        // Nothing by name: let the AI find it by meaning, when it's on.
        let ai_on = config::get_bool(&config::read("ai"), "enabled").unwrap_or(false);
        if !ai_on || query.chars().count() < 3 {
            self.list(
                &[],
                Some("No settings match. Turn on AI to search by meaning."),
            );
            return;
        }
        self.list(&[], Some("Searching by meaning…"));
        let search = self.searches.get();
        let shell = Rc::downgrade(self);
        self.debounce.run(Duration::from_millis(350), move || {
            glib::spawn_future_local(async move {
                let scores = rank(&query).await;
                let Some(shell) = shell.upgrade() else { return };
                if shell.searches.get() != search {
                    return;
                }
                ui::clear(&shell.results);
                match scores {
                    Ok(scores) => {
                        let mut ranked: Vec<(f64, (&str, &str))> = scores
                            .into_iter()
                            .zip(INDEX.iter().copied())
                            .filter(|(score, _)| *score >= 0.5)
                            .collect();
                        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
                        let found: Vec<(&str, &str)> =
                            ranked.into_iter().take(4).map(|(_, entry)| entry).collect();
                        let note = if found.is_empty() {
                            "No settings match."
                        } else {
                            "Ranked by AI"
                        };
                        shell.list(&found, Some(note));
                    }
                    Err(error) => shell.list(&[], Some(&format!("No settings match. ({error})"))),
                }
            });
        });
    }

    fn list(self: &Rc<Self>, found: &[(&'static str, &'static str)], note: Option<&str>) {
        *self.first.borrow_mut() = found.first().map(|(_, pane)| *pane);
        for (index, (label, pane)) in found.iter().enumerate() {
            let content = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let name = gtk::Label::builder().label(*label).xalign(0.0).build();
            content.append(&name);
            let where_ = gtk::Label::builder()
                .label(panes::find(pane).map_or("", |pane| pane.label))
                .xalign(0.0)
                .build();
            where_.add_css_class("pane-name");
            content.append(&where_);
            let button = gtk::Button::builder().child(&content).build();
            button.add_css_class("result");
            if index == 0 {
                button.add_css_class("first");
            }
            let (shell, pane) = (Rc::downgrade(self), *pane);
            button.connect_clicked(move |_| {
                if let Some(shell) = shell.upgrade() {
                    shell.show(pane);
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

async fn rank(query: &str) -> Result<Vec<f64>, String> {
    let connection = bus::session().await.map_err(|error| error.to_string())?;
    let proxy = AiProxy::new(&connection)
        .await
        .map_err(|error| bus::message(error, "The AI daemon"))?;
    let items = INDEX.iter().map(|(label, _)| label.to_string()).collect();
    proxy
        .rank_for("settings", query, items)
        .await
        .map_err(|error| bus::message(error, "The AI daemon"))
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

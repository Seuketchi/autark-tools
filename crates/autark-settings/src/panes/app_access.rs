//! App access: which apps may use the network. A picture of who gets through, a search over the apps, and a
//! drop-down for each, those decided apart from those that will be asked. The answers are read from
//! `/etc/autark/net.d` and changed through `autark-netpolicy`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::TAU;
use std::rc::Rc;

use autark_common::theme;
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui::{chain, live};
use crate::{bus, icon, ui};

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("App access", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let view = View::new(
        Rc::new(installed_apps()),
        Rc::new(PolicyDir(NET_D.into())),
        status.clone(),
    );
    column.append(&view.picture);
    column.append(&view.search);
    column.append(&view.list);
    ui::status_at_top(&column, &status);
    view.draw();
    // The page keeps the view its controls call on, and reads the answers afresh each time it shows.
    page.connect_map(move |_| view.draw());
    page.upcast()
}

/// How many apps have an answer, for the row that leads here.
pub(super) fn decided() -> usize {
    merge_policies(&PolicyDir(NET_D.into()).files()).len()
}

/// What the owner can say an app may do on the network, in the words the pane shows. `Ask` is an app with no answer yet:
/// the firewall asks about it the first time it connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Ask,
    Allow,
    LocalOnly,
    TailnetOnly,
    Block,
}

impl Access {
    /// The four answers an owner can give, in the order the drop-down shows them.
    pub const CHOICES: [Access; 4] = [
        Access::Allow,
        Access::LocalOnly,
        Access::TailnetOnly,
        Access::Block,
    ];

    /// The word the policy files use (`allow`, `lan`, `tailnet`, `block`). `Ask` has none: it is no line at all.
    pub fn policy(self) -> Option<&'static str> {
        match self {
            Access::Ask => None,
            Access::Allow => Some("allow"),
            Access::LocalOnly => Some("lan"),
            Access::TailnetOnly => Some("tailnet"),
            Access::Block => Some("block"),
        }
    }

    pub fn from_policy(word: &str) -> Option<Self> {
        Self::CHOICES
            .into_iter()
            .find(|access| access.policy() == Some(word))
    }

    pub fn label(self) -> &'static str {
        match self {
            Access::Ask => "Asks first",
            Access::Allow => "Allow",
            Access::LocalOnly => "Local network only",
            Access::TailnetOnly => "Tailnet only",
            Access::Block => "Block",
        }
    }
}

/// An installed app: its desktop id without `.desktop` (what the firewall keys on) and the name to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub access: Access,
    /// A policy line for an app that isn't installed (any more).
    pub installed: bool,
}

/// What the policy files in `/etc/autark/net.d` say, as `autark-netpolicy` reads them: `(file name, text)` in name
/// order, a later file winning over an earlier one, a file that doesn't parse ignored whole and a line that isn't one of
/// the four words ignored alone.
pub fn merge_policies(files: &[(String, String)]) -> BTreeMap<String, Access> {
    let mut merged = BTreeMap::new();
    for (name, text) in files {
        if !name.ends_with(".toml") {
            continue;
        }
        let Ok(table) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(apps) = table.get("apps").and_then(toml::Value::as_table) else {
            continue;
        };
        for (app, value) in apps {
            if let Some(access) = value.as_str().and_then(Access::from_policy) {
                merged.insert(app.clone(), access);
            }
        }
    }
    merged
}

/// Installed apps by name, then policy lines for apps that aren't installed, by id.
pub fn app_rows(apps: &[App], policies: &BTreeMap<String, Access>) -> Vec<AppRow> {
    let mut rows: Vec<AppRow> = apps
        .iter()
        .map(|app| AppRow {
            id: app.id.clone(),
            name: app.name.clone(),
            access: policies.get(&app.id).copied().unwrap_or(Access::Ask),
            installed: true,
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.id.clone()));
    let gone = policies
        .iter()
        .filter(|(id, _)| !apps.iter().any(|app| &app.id == *id))
        .map(|(id, access)| AppRow {
            id: id.clone(),
            name: id.clone(),
            access: *access,
            installed: false,
        });
    rows.extend(gone);
    rows
}

/// Where the owner's answers go. They are read from the files in `/etc/autark/net.d`, which anyone may read, and changed
/// by `autark-netpolicy` (the root daemon), which asks polkit for an administrator's password: Settings never writes them.
pub trait AppAccess {
    /// Every `*.toml` of the policy directory as `(name, text)`, sorted by name.
    fn files(&self) -> Vec<(String, String)>;
    /// Saves `access` for `app`, or says why it could not be.
    fn set(&self, app: &str, access: Access, done: Done);
}

/// What `NetPolicy1.SetPolicy(s app, s policy)` is called with for an answer, or why there is no such call.
pub fn set_call(app: &str, access: Access) -> Result<(String, &'static str), String> {
    match access.policy() {
        Some(word) => Ok((app.to_owned(), word)),
        None => Err("An app can't be put back to asking from here.".to_owned()),
    }
}

#[zbus::proxy(
    interface = "org.autark.NetPolicy1",
    default_service = "org.autark.NetPolicy1",
    default_path = "/org/autark/NetPolicy1"
)]
trait NetPolicy {
    fn set_policy(&self, app: &str, policy: &str) -> zbus::Result<()>;
}

/// The policy directory, read as the user (it's world-readable, root-owned); answers go to the daemon.
pub struct PolicyDir(pub std::path::PathBuf);

pub const NET_D: &str = "/etc/autark/net.d";
impl AppAccess for PolicyDir {
    fn files(&self) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                name.ends_with(".toml").then_some(())?;
                Some((name, std::fs::read_to_string(entry.path()).ok()?))
            })
            .collect();
        files.sort();
        files
    }

    fn set(&self, app: &str, access: Access, done: Done) {
        let (app, word) = match set_call(app, access) {
            Ok(call) => call,
            Err(why) => return done(Err(why)),
        };
        glib::spawn_future_local(async move {
            let result = async {
                let connection = bus::system().await?;
                NetPolicyProxy::new(&connection)
                    .await?
                    .set_policy(&app, word)
                    .await
            }
            .await;
            done(result.map_err(|error| bus::message(error, "autark-netpolicy")));
        });
    }
}

/// How a change ends.
pub type Done = Box<dyn FnOnce(Result<(), String>)>;

/// The apps that have a launcher entry.
fn installed_apps() -> Vec<App> {
    gtk::gio::AppInfo::all()
        .iter()
        .filter(|app| app.should_show())
        .filter_map(|app| {
            let id = app.id()?;
            Some(App {
                id: id.strip_suffix(".desktop").unwrap_or(&id).to_owned(),
                name: app.name().to_string(),
            })
        })
        .collect()
}

/// Where an app's traffic ends up, as the picture draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Internet,
    Local,
    Tailnet,
    Blocked,
}

/// The apps the picture shows: the first that gets out, the first kept to a network nearby, and the first stopped.
fn lanes(rows: &[AppRow]) -> Vec<(&AppRow, Reach)> {
    let first = |wanted: &[(Access, Reach)]| {
        rows.iter().find_map(|row| {
            wanted
                .iter()
                .find(|(access, _)| *access == row.access)
                .map(|(_, reach)| (row, *reach))
        })
    };
    [
        first(&[(Access::Allow, Reach::Internet)]),
        first(&[
            (Access::LocalOnly, Reach::Local),
            (Access::TailnetOnly, Reach::Tailnet),
        ]),
        first(&[(Access::Block, Reach::Blocked)]),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The picture's width in the design, which what lies on it is placed by.
const WIDE: f64 = 620.0;
const HOUSE: &str = "M4 11L12 4L20 11L20 20L4 20ZM10 20L10 14L14 14L14 20";

/// An app's line: from its sign to where it ends, and where its dot rests along it.
fn path(reach: Reach) -> ((f64, f64), (f64, f64), f64) {
    match reach {
        Reach::Internet => ((78.0, 44.0), (506.0, 61.0), 0.65),
        Reach::Local | Reach::Tailnet => ((78.0, 108.0), (376.0, 131.0), 0.8),
        Reach::Blocked => ((78.0, 172.0), (232.0, 160.7), 0.94),
    }
}

/// Who gets through: the apps on the left, the wall, and where each line goes.
fn picture(lanes: &[(&AppRow, Reach)], icons: &HashMap<String, gio::Icon>) -> gtk::Overlay {
    let frame = live::picture(live::SCENE);
    let reaches: Vec<Reach> = lanes.iter().map(|(_, reach)| *reach).collect();
    let area = gtk::DrawingArea::new();
    area.set_can_target(false);
    let seconds = Rc::new(Cell::new(None::<f64>));
    area.set_draw_func({
        let (seconds, reaches) = (seconds.clone(), reaches.clone());
        move |_, cr, width, _| {
            cr.translate((f64::from(width) - WIDE) / 2.0, 0.0);
            draw(cr, &reaches, seconds.get());
        }
    });
    theme::redraw_on_change(&area);
    if !reaches.is_empty() {
        live::animate(&area, move |now| {
            seconds.set(Some(now));
            true
        });
    }
    frame.add_overlay(&area);

    let field = gtk::Fixed::new();
    field.set_size_request(WIDE as i32, -1);
    field.set_halign(gtk::Align::Center);
    field.set_valign(gtk::Align::Start);
    field.set_can_target(false);
    let words = |text: &str, class: &str| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label
    };
    let centred = |text: &str, x: f64, y: f64| {
        let label = words(text, "app-end");
        label.set_size_request(140, -1);
        field.put(&label, x - 70.0, y);
    };
    centred("Internet", 536.0, 96.0);
    for (row, reach) in lanes {
        let ((_, y), ..) = path(*reach);
        field.put(&app_icon(icons.get(&row.id)), 46.0, y - 16.0);
        let name = words(&row.name, "app-end");
        name.set_size_request(150, -1);
        name.set_xalign(0.0);
        let dy = if *reach == Reach::Internet {
            -25.0
        } else {
            7.0
        };
        field.put(&name, 86.0, y + dy);
        match reach {
            Reach::Local => centred("Local network", 400.0, 160.0),
            Reach::Tailnet => centred("Tailnet", 400.0, 160.0),
            Reach::Internet | Reach::Blocked => {}
        }
    }
    if lanes.is_empty() {
        field.put(
            &words("Apps ask the first time they connect.", "app-end"),
            24.0,
            98.0,
        );
    }
    frame.add_overlay(&field);
    frame
}

fn draw(cr: &gtk::cairo::Context, reaches: &[Reach], seconds: Option<f64>) {
    let look = theme::look();
    let palette = &look.palette;
    theme::set_source(cr, &palette.text, 0.22);
    cr.set_line_width(4.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.move_to(240.0, 28.0);
    cr.line_to(240.0, 188.0);
    cr.stroke().ok();
    let glyph = |x: f64, y: f64, size: f64, path: &str, colour: &str| {
        cr.save().ok();
        cr.translate(x - size / 2.0, y - size / 2.0);
        live::source(cr, colour);
        cr.new_path();
        icon::stroke(cr, path, size);
        cr.restore().ok();
    };
    for reach in reaches {
        let ((x, y), (to_x, to_y), rest) = path(*reach);
        let colour = if *reach == Reach::Blocked {
            &palette.danger
        } else {
            &palette.accent
        };
        theme::set_source(cr, colour, 1.0);
        cr.set_line_width(2.0);
        cr.move_to(x, y);
        cr.line_to(to_x, to_y);
        cr.stroke().ok();
        // Still, it rests where the design has it; moving, it runs from the app once every three seconds.
        let along = seconds.map_or(rest, |seconds| (rest + seconds / 3.0).fract());
        for (radius, alpha) in [(9.0, 0.22), (4.0, 1.0)] {
            theme::set_source(cr, colour, alpha);
            cr.new_path();
            cr.arc(
                x + (to_x - x) * along,
                y + (to_y - y) * along,
                radius,
                0.0,
                TAU,
            );
            cr.fill().ok();
        }
    }
    live::bubble(cr, 536.0, 62.0, 30.0);
    glyph(536.0, 62.0, 24.0, chain::GLOBE, &palette.text);
    let nearby = if reaches.contains(&Reach::Tailnet) {
        Some(chain::SHIELD)
    } else {
        reaches.contains(&Reach::Local).then_some(HOUSE)
    };
    if let Some(sign) = nearby {
        live::bubble(cr, 400.0, 132.0, 24.0);
        glyph(400.0, 132.0, 22.0, sign, &palette.text);
    }
    if reaches.contains(&Reach::Blocked) {
        live::disc(cr, 240.0, 160.0, 12.0, &palette.danger);
        glyph(240.0, 160.0, 16.0, "M7 7L17 17M17 7L7 17", "#FFFFFF");
    }
}

/// An app's own icon, 32 px.
fn app_icon(found: Option<&gio::Icon>) -> gtk::Image {
    // A name the icon theme doesn't know would draw as a torn page.
    let known = found.filter(|icon| {
        gtk::gdk::Display::default()
            .is_some_and(|display| gtk::IconTheme::for_display(&display).has_gicon(*icon))
    });
    let image = known.map_or_else(
        || gtk::Image::from_icon_name("application-x-executable"),
        gtk::Image::from_gicon,
    );
    image.set_pixel_size(32);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    image
}

/// A row the search can hide, with the section it stands in.
struct Line {
    row: gtk::Box,
    name: String,
    section: gtk::Box,
}

struct View {
    apps: Rc<Vec<App>>,
    icons: HashMap<String, gio::Icon>,
    store: Rc<dyn AppAccess>,
    status: gtk::Label,
    picture: gtk::Box,
    search: gtk::SearchEntry,
    list: gtk::Box,
    lines: RefCell<Vec<Line>>,
    none: RefCell<Option<gtk::Box>>,
}

impl View {
    fn new(apps: Rc<Vec<App>>, store: Rc<dyn AppAccess>, status: gtk::Label) -> Rc<Self> {
        let icons = gio::AppInfo::all()
            .iter()
            .filter_map(|app| {
                let id = app.id()?;
                let id = id.strip_suffix(".desktop").unwrap_or(&id).to_owned();
                Some((id, app.icon()?))
            })
            .collect();
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search apps"));
        search.add_css_class("app-search");
        ui::name(&search, "Search apps");
        let view = Rc::new(Self {
            apps,
            icons,
            store,
            status,
            picture: gtk::Box::new(gtk::Orientation::Vertical, 0),
            search,
            list: gtk::Box::new(gtk::Orientation::Vertical, 20),
            lines: RefCell::default(),
            none: RefCell::default(),
        });
        let weak = Rc::downgrade(&view);
        view.search.connect_search_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.filter();
            }
        });
        view
    }

    /// Draws the picture and the list from what is saved.
    fn draw(self: &Rc<Self>) {
        let policies = merge_policies(&self.store.files());
        let rows = app_rows(&self.apps, &policies);
        ui::clear(&self.picture);
        self.picture.append(&picture(&lanes(&rows), &self.icons));
        ui::clear(&self.list);
        let mut lines = Vec::new();
        for (heading, decided) in [("You decided", true), ("Asks first", false)] {
            let some: Vec<&AppRow> = rows
                .iter()
                .filter(|row| (row.access != Access::Ask) == decided)
                .collect();
            if some.is_empty() {
                continue;
            }
            let group = ui::group();
            let section = ui::section(heading, None, &group);
            for row in some {
                let line = self.row(row);
                group.append(&line);
                lines.push(Line {
                    row: line,
                    name: row.name.to_lowercase(),
                    section: section.clone(),
                });
            }
            self.list.append(&section);
        }
        let none = ui::group();
        let label = gtk::Label::new(Some("No apps found."));
        label.set_size_request(-1, 65);
        none.append(&label);
        self.list.append(&none);
        self.none.replace(Some(none));
        self.lines.replace(lines);
        self.filter();
    }

    fn row(self: &Rc<Self>, row: &AppRow) -> gtk::Box {
        let mut options: Vec<(&str, &str)> = Vec::new();
        if row.access == Access::Ask {
            options.push(("ask", Access::Ask.label()));
        }
        options.extend(
            Access::CHOICES
                .iter()
                .map(|access| (access.policy().unwrap_or(""), access.label())),
        );
        let current = row.access.policy().unwrap_or("ask");
        let dropdown = ui::choice(&options, current, {
            let (view, id) = (Rc::downgrade(self), row.id.clone());
            move |choice| {
                let (Some(view), Some(access)) = (view.upgrade(), Access::from_policy(choice))
                else {
                    return;
                };
                let again = view.clone();
                view.store.set(
                    &id,
                    access,
                    Box::new(move |result| {
                        again.status.set_visible(result.is_err());
                        if let Err(why) = &result {
                            again.status.set_label(why);
                        }
                        // What is saved is drawn again: a refused answer goes back, a first one moves up.
                        glib::idle_add_local_once(move || {
                            ui::rebuild_keeping_focus(&[&again.list], || again.draw());
                        });
                    }),
                );
            }
        });
        dropdown.set_widget_name(&format!("net:app:{}", row.id));
        let note = (!row.installed).then_some("Not installed");
        let line = ui::item(
            &app_icon(self.icons.get(&row.id)),
            &row.name,
            note,
            Some(dropdown.upcast_ref()),
        );
        line.add_css_class("app-access-row");
        ui::name(&dropdown, &format!("Network access for {}", row.name));
        line
    }

    /// Shows the rows whose name holds what is searched for, and says when none does.
    fn filter(&self) {
        let wanted = self.search.text().trim().to_lowercase();
        let lines = self.lines.borrow();
        for line in lines.iter() {
            line.row.set_visible(line.name.contains(&wanted));
            let any = lines
                .iter()
                .any(|other| other.section == line.section && other.name.contains(&wanted));
            line.section.set_visible(any);
        }
        if let Some(none) = self.none.borrow().as_ref() {
            none.set_visible(!lines.iter().any(|line| line.name.contains(&wanted)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> (String, String) {
        (name.to_owned(), text.to_owned())
    }

    /// Answers that stay in memory.
    struct Answers(RefCell<Vec<(String, Access)>>);

    impl AppAccess for Answers {
        fn files(&self) -> Vec<(String, String)> {
            let lines: String = self
                .0
                .borrow()
                .iter()
                .map(|(app, access)| format!("\"{app}\" = \"{}\"\n", access.policy().unwrap()))
                .collect();
            vec![("00.toml".to_owned(), format!("[apps]\n{lines}"))]
        }

        fn set(&self, app: &str, access: Access, done: Done) {
            self.0.borrow_mut().push((app.to_owned(), access));
            done(Ok(()));
        }
    }

    fn dropdown(root: &gtk::Widget) -> Option<gtk::DropDown> {
        root.clone().downcast().ok().or_else(|| {
            std::iter::successors(root.first_child(), |child| child.next_sibling())
                .find_map(|child| dropdown(&child))
        })
    }

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn the_picture_takes_one_app_for_each_way() {
        let apps = [
            app("a", "Browser"),
            app("b", "Chat"),
            app("c", "Drive"),
            app("d", "Editor"),
            app("e", "Feeds"),
        ];
        let policies = merge_policies(&[file(
            "10.toml",
            "[apps]\nb = \"tailnet\"\nc = \"allow\"\nd = \"block\"\ne = \"allow\"\n",
        )]);
        let rows = app_rows(&apps, &policies);
        let seen: Vec<(&str, Reach)> = lanes(&rows)
            .into_iter()
            .map(|(row, reach)| (row.id.as_str(), reach))
            .collect();
        assert_eq!(
            seen,
            [
                ("c", Reach::Internet),
                ("b", Reach::Tailnet),
                ("d", Reach::Blocked)
            ]
        );
        assert!(lanes(&app_rows(&apps, &BTreeMap::new())).is_empty());
    }

    fn search_entry(root: &gtk::Widget) -> Option<gtk::SearchEntry> {
        root.clone().downcast().ok().or_else(|| {
            std::iter::successors(root.first_child(), |child| child.next_sibling())
                .find_map(|child| search_entry(&child))
        })
    }

    /// The page holds what its search and drop-downs call on, once `build` has returned.
    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_built_page_answers_its_search() {
        gtk::init().expect("a display");
        let page = build();
        search_entry(&page)
            .expect("the search")
            .set_text("no app is called this");
        crate::ui::tests::settle(500);
        let mut found = Vec::new();
        visible(&page, &mut found);
        assert!(
            found.iter().any(|text| text == "No apps found."),
            "{found:?}"
        );
        assert!(!found.iter().any(|text| text == "Asks first"), "{found:?}");
    }

    fn visible(widget: &gtk::Widget, found: &mut Vec<String>) {
        if !widget.get_visible() {
            return;
        }
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            found.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            visible(&next, found);
            child = next.next_sibling();
        }
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn the_decided_apps_stand_apart_and_the_search_narrows_both() {
        gtk::init().expect("a display");
        let apps = Rc::new(vec![app("chat", "Chat"), app("drive", "Drive")]);
        let store = Rc::new(Answers(RefCell::new(vec![("drive".into(), Access::Block)])));
        let view = View::new(apps, store, gtk::Label::new(None));
        view.draw();
        let listed = || {
            let mut found = Vec::new();
            visible(view.list.upcast_ref(), &mut found);
            let keep = [
                "You decided",
                "Asks first",
                "Chat",
                "Drive",
                "No apps found.",
            ];
            found.retain(|text| keep.contains(&text.as_str()));
            found
        };
        assert_eq!(listed(), ["You decided", "Drive", "Asks first", "Chat"]);
        view.search.set_text("cha");
        view.filter();
        assert_eq!(listed(), ["Asks first", "Chat"]);
        view.search.set_text("spotify");
        view.filter();
        assert_eq!(listed(), ["No apps found."]);
    }

    #[test]
    fn the_four_answers_map_to_the_policy_words_and_back() {
        let words = ["allow", "lan", "tailnet", "block"];
        for (access, word) in Access::CHOICES.iter().zip(words) {
            assert_eq!(access.policy(), Some(word));
            assert_eq!(Access::from_policy(word), Some(*access));
        }
        assert_eq!(Access::Ask.policy(), None);
        assert_eq!(Access::from_policy("ask"), None);
        assert_eq!(Access::from_policy("Allow"), None);
    }

    #[test]
    fn the_drop_down_says_local_network_only_and_tailnet_only() {
        let labels: Vec<&str> = Access::CHOICES.iter().map(|a| a.label()).collect();
        assert_eq!(
            labels,
            ["Allow", "Local network only", "Tailnet only", "Block"]
        );
    }

    #[test]
    fn a_later_file_wins_and_the_asked_file_is_read_first() {
        let policies = merge_policies(&[
            file(
                "00-asked.toml",
                "[apps]\nfirefox = \"block\"\nkate = \"lan\"\n",
            ),
            file("10-owner.toml", "[apps]\nfirefox = \"allow\"\n"),
        ]);
        assert_eq!(policies["firefox"], Access::Allow);
        assert_eq!(policies["kate"], Access::LocalOnly);
    }

    #[test]
    fn a_broken_file_or_line_is_ignored_like_the_firewall_does() {
        let policies = merge_policies(&[
            file("00-asked.toml", "[apps]\nfirefox = \"block\"\n"),
            file("10-broken.toml", "[apps\nfirefox = \"allow\"\n"),
            file(
                "20-lines.toml",
                "[apps]\nkate = \"sometimes\"\n\"org.gnome.Calculator\" = \"tailnet\"\nbad = 3\n",
            ),
            file("30-notes.txt", "[apps]\nfirefox = \"lan\"\n"),
        ]);
        assert_eq!(policies["firefox"], Access::Block);
        assert!(!policies.contains_key("kate"));
        assert!(!policies.contains_key("bad"));
        assert_eq!(policies["org.gnome.Calculator"], Access::TailnetOnly);
    }

    #[test]
    fn an_app_with_no_line_is_asked_and_rows_sort_by_name() {
        let apps = [
            App {
                id: "org.gnome.Calculator".into(),
                name: "calculator".into(),
            },
            App {
                id: "firefox".into(),
                name: "Firefox".into(),
            },
            App {
                id: "kate".into(),
                name: "Kate".into(),
            },
        ];
        let policies = merge_policies(&[file(
            "10.toml",
            "[apps]\nfirefox = \"lan\"\ngone = \"block\"\n",
        )]);
        let rows = app_rows(&apps, &policies);
        let seen: Vec<(&str, Access, bool)> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.access, r.installed))
            .collect();
        assert_eq!(
            seen,
            [
                ("org.gnome.Calculator", Access::Ask, true),
                ("firefox", Access::LocalOnly, true),
                ("kate", Access::Ask, true),
                ("gone", Access::Block, false),
            ]
        );
    }

    #[test]
    fn an_answer_is_sent_to_the_daemon_as_the_app_and_the_policy_word() {
        assert_eq!(
            set_call("org.gnome.Calculator", Access::LocalOnly),
            Ok(("org.gnome.Calculator".to_owned(), "lan"))
        );
        assert_eq!(set_call("firefox", Access::Block).unwrap().1, "block");
        assert_eq!(
            set_call("firefox", Access::TailnetOnly).unwrap().1,
            "tailnet"
        );
        assert_eq!(set_call("firefox", Access::Allow).unwrap().1, "allow");
    }

    #[test]
    fn an_app_cannot_be_put_back_to_asking() {
        assert!(set_call("firefox", Access::Ask).is_err());
        let seen = Rc::new(RefCell::new(None));
        let store = PolicyDir("/nonexistent".into());
        let sink = seen.clone();
        store.set(
            "firefox",
            Access::Ask,
            Box::new(move |result| *sink.borrow_mut() = Some(result)),
        );
        assert!(seen.borrow().as_ref().unwrap().is_err());
        assert!(store.files().is_empty());
    }

    #[test]
    fn the_policy_directory_is_read_in_name_order() {
        let dir = std::env::temp_dir().join(format!("autark-net-d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("10-owner.toml"), "[apps]\nb = \"allow\"\n").unwrap();
        std::fs::write(dir.join("00-asked.toml"), "[apps]\na = \"block\"\n").unwrap();
        std::fs::write(dir.join("README"), "x").unwrap();
        let files = PolicyDir(dir.clone()).files();
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["00-asked.toml", "10-owner.toml"]);
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn an_answered_app_is_no_longer_offered_asks_first() {
        gtk::init().expect("a display");
        let apps = Rc::new(vec![App {
            id: "kate".into(),
            name: "Kate".into(),
        }]);
        let store = Rc::new(Answers(RefCell::default()));
        let view = View::new(apps, store.clone(), gtk::Label::new(None));
        view.draw();
        let body = view.list.clone();
        let choices = |body: &gtk::Box| {
            dropdown(body.upcast_ref())
                .expect("a drop-down")
                .model()
                .unwrap()
                .n_items()
        };
        assert_eq!(choices(&body), 5);
        dropdown(body.upcast_ref()).unwrap().set_selected(1);
        while gtk::glib::MainContext::default().iteration(false) {}
        assert_eq!(*store.0.borrow(), [("kate".to_owned(), Access::Allow)]);
        assert_eq!(choices(&body), 4, "what would be ignored is not offered");
        assert_eq!(dropdown(body.upcast_ref()).unwrap().selected(), 0);
    }
}

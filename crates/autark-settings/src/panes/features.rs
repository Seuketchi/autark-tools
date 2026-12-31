//! Features: the optional tools, from the recipes that declare a `group=`, to install and remove. Each row shows what
//! the recipe says it costs (`idle_cost=`, and the `permissions=` it asks for) as chips, never a guess: a recipe
//! without them shows no chip. A preset installs, in one go, every feature that fits a description the recipes' own
//! metadata can answer, such as "nothing runs until you use it". Installing and removing are root's, so they go
//! through the helper with your password, as Software Updates does (see `privileged.rs`); the helper takes only
//! recipes that declare a group, so nothing here can remove the base system. What's installed is `autark-pkg list`,
//! which needs no root.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use autark_common::{motion, theme};
use autark_pkg::recipe::{self, IdleCost, Recipe};
use gtk::glib;
use gtk::prelude::*;

use crate::ui::live;
use crate::{icon, privileged, ui};

const RECIPES: &str = "/usr/src/autark/scripts/pkg";

/// How many packages the helper takes in one call (its `MAX_NAMES`); a preset with more goes in several.
const BATCH: usize = 32;

/// `names` in calls of at most [`BATCH`], in order.
fn batches(names: &[String]) -> Vec<Vec<String>> {
    names.chunks(BATCH).map(<[String]>::to_vec).collect()
}

/// An optional tool: a recipe with a group, and whether it's installed.
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    pub name: String,
    pub description: String,
    pub group: String,
    pub idle_cost: Option<IdleCost>,
    pub permissions: Vec<String>,
    /// The installed version, when it is installed.
    pub installed: Option<String>,
}

/// A small label at a row's end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub text: String,
    /// Whether it deserves notice: a cost above low, or a permission.
    pub notable: bool,
}

/// Plain words for the tools we know: the package, what you get, and a line about it. The recipes are written for
/// whoever builds them; a package that isn't here shows its own name and description.
const PLAIN: [(&str, &str, &str); 11] = [
    (
        "atuin",
        "Searchable command history",
        "Find a command you typed before by any part of it",
    ),
    (
        "bat",
        "Coloured file viewer",
        "Shows files in the terminal with code in colour",
    ),
    (
        "cuda-nvrtc",
        "NVIDIA support for hashcat",
        "Lets hashcat run on an NVIDIA graphics chip",
    ),
    (
        "cups",
        "Printing library some apps need",
        "Apps such as Discord need it to start; it doesn't add printing",
    ),
    (
        "eza",
        "Friendlier file lists",
        "A replacement for ls, the command that lists files",
    ),
    (
        "libnotify",
        "Notifications from scripts",
        "Lets programs and the notify-send command show notifications",
    ),
    (
        "nvidia-utils",
        "NVIDIA graphics support",
        "What apps need to draw with an NVIDIA graphics chip",
    ),
    (
        "starship",
        "Nicer terminal prompt",
        "Shows the folder, the Git branch and more where you type",
    ),
    (
        "tesseract",
        "Copy text from screenshots",
        "Reads English text in a picture you capture",
    ),
    (
        "tmux",
        "Split terminal sessions",
        "Several terminals in one window, which keep running if it closes",
    ),
    (
        "xdg-utils",
        "Open links from the terminal",
        "Lets programs open links and files in your apps",
    ),
];

/// What a feature is called, and the line under it.
fn words(feature: &Feature) -> (&str, String) {
    match PLAIN.iter().find(|(name, ..)| *name == feature.name) {
        Some((_, title, line)) => (title, (*line).to_owned()),
        None => (&feature.name, feature.description.clone()),
    }
}

/// The package's name and version, to look it up or remove it by hand.
fn package(feature: &Feature) -> String {
    match &feature.installed {
        Some(version) => format!("Package {}, version {version}", feature.name),
        None => format!("Package {}", feature.name),
    }
}

/// The sign for a tool we know, on 24 units; a parcel for any other.
fn glyph(name: &str) -> &'static str {
    match name {
        "cups" => {
            "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M16 13H8M16 17H8M10 9H8"
        }
        "libnotify" => "M6 9a6 6 0 0 1 12 0c0 6 2 8 2 8H4c0 0 2-2 2-8M10.5 20.5a2 2 0 0 0 3 0",
        "xdg-utils" => {
            "M10 13a5 5 0 0 0 7.5 0.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-0.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"
        }
        "cuda-nvrtc" => {
            "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.8-3.8a6 6 0 0 1-7.9 7.9l-6.9 6.9a2.1 2.1 0 0 1-3-3l6.9-6.9a6 6 0 0 1 7.9-7.9l-3.8 3.8z"
        }
        "nvidia-utils" => "M13 2L3 14h9l-1 8l10-12h-9z",
        "tesseract" => {
            "M3 7V5a2 2 0 0 1 2-2h2M17 3h2a2 2 0 0 1 2 2v2M21 17v2a2 2 0 0 1-2 2h-2M7 21H5a2 2 0 0 1-2-2v-2M7 8h8M7 12h10M7 16h6"
        }
        "atuin" => "M3 12a9 9 0 1 0 9-9a10 10 0 0 0-6.7 2.7L3 8M3 3v5h5M12 7v5l4 2",
        "bat" => {
            "M2 12c0 0 3-7 10-7c7 0 10 7 10 7c0 0-3 7-10 7c-7 0-10-7-10-7zM12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6z"
        }
        "eza" => "M8 6h13M8 12h13M8 18h13M3 6h0.01M3 12h0.01M3 18h0.01",
        "starship" => "M4 17l6-6l-6-6M12 19h8",
        "tmux" => {
            "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM15 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1zM4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z"
        }
        _ => {
            "M21 8a2 2 0 0 0-1-1.7l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.7l7 4a2 2 0 0 0 2 0l7-4a2 2 0 0 0 1-1.7zM3.3 7l8.7 5l8.7-5M12 22V12"
        }
    }
}

/// What a recipe says about a feature's cost, as chips: its idle cost if stated, then each permission.
pub fn chips(feature: &Feature) -> Vec<Chip> {
    let cost = feature.idle_cost.map(|cost| Chip {
        text: match cost {
            IdleCost::None => "No background use",
            IdleCost::Low => "Light background use",
            IdleCost::Medium => "Some background use",
            IdleCost::High => "Heavy background use",
        }
        .to_owned(),
        notable: cost > IdleCost::Low,
    });
    cost.into_iter()
        .chain(feature.permissions.iter().map(|permission| Chip {
            text: match permission.as_str() {
                "network" => "Uses the network".to_owned(),
                "microphone" => "Uses the microphone".to_owned(),
                "camera" => "Uses the camera".to_owned(),
                "screen" => "Sees your screen".to_owned(),
                "files" => "Uses your files".to_owned(),
                other => format!("May use: {}", other.replace(['-', '_'], " ")),
            },
            notable: true,
        }))
        .collect()
}

/// The recipes that declare a group, by group and then name, with what's installed (`name -> version`).
pub fn features(
    recipes: &BTreeMap<String, Recipe>,
    installed: &BTreeMap<String, String>,
) -> Vec<Feature> {
    let mut out: Vec<Feature> = recipes
        .values()
        .filter_map(|recipe| {
            Some(Feature {
                name: recipe.name.clone(),
                description: recipe.description.clone(),
                group: recipe.group.clone()?,
                idle_cost: recipe.idle_cost,
                permissions: recipe.permissions.clone(),
                installed: installed.get(&recipe.name).cloned(),
            })
        })
        .collect();
    out.sort_by(|a, b| (&a.group, &a.name).cmp(&(&b.group, &b.name)));
    out
}

/// The features under each group heading, in order (`features` has sorted them).
pub fn grouped(features: &[Feature]) -> Vec<(&str, Vec<&Feature>)> {
    let mut out: Vec<(&str, Vec<&Feature>)> = Vec::new();
    for feature in features {
        match out.last_mut() {
            Some((group, members)) if *group == feature.group => members.push(feature),
            _ => out.push((&feature.group, vec![feature])),
        }
    }
    out
}

/// `autark-pkg list`: one `name version` per line, with ` (held)` after a held one.
pub fn parse_installed(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.to_owned(), words.next()?.to_owned()))
        })
        .collect()
}

/// A named choice of features, decided by what their recipes say.
pub struct Preset {
    pub name: &'static str,
    pub note: &'static str,
    wanted: fn(&Feature) -> bool,
}

pub const PRESETS: [Preset; 3] = [
    Preset {
        name: "Nothing in the background",
        note: "Only tools that do nothing until you use them",
        wanted: |feature| feature.idle_cost == Some(IdleCost::None),
    },
    Preset {
        name: "Light",
        note: "Tools that use little or nothing in the background",
        wanted: |feature| feature.idle_cost.is_some_and(|cost| cost <= IdleCost::Low),
    },
    Preset {
        name: "Everything",
        note: "Every optional tool",
        wanted: |_| true,
    },
];

impl Preset {
    /// What applying it installs: its features that aren't installed yet. A preset never removes anything.
    pub fn to_install(&self, features: &[Feature]) -> Vec<String> {
        features
            .iter()
            .filter(|feature| (self.wanted)(feature) && feature.installed.is_none())
            .map(|feature| feature.name.clone())
            .collect()
    }

    /// The line under its name: what it is, then what pressing Install would give you.
    fn says(&self, features: &[Feature]) -> String {
        let missing = self.to_install(features);
        let gets: Vec<&str> = features
            .iter()
            .filter(|feature| missing.contains(&feature.name))
            .map(|feature| words(feature).0)
            .collect();
        if gets.is_empty() {
            format!("{}. You have all of these.", self.note)
        } else {
            format!("{}. Adds: {}.", self.note, gets.join(", "))
        }
    }
}

/// What the door on Apps says: nothing when it can't be told.
pub fn installed_said(loaded: &Loaded) -> Option<String> {
    let installed = loaded.features.iter().filter(|f| f.installed.is_some());
    loaded
        .unknown
        .is_none()
        .then(|| format!("{} installed", installed.count()))
}

/// Reads for the door on Apps; slow enough to run off the main thread.
pub fn door_said() -> Option<String> {
    load().ok().and_then(|loaded| installed_said(&loaded))
}

/// The recipes and what's installed, read off the main thread.
pub struct Loaded {
    features: Vec<Feature>,
    /// Why what's installed couldn't be read, when it couldn't; buttons stay off then.
    unknown: Option<String>,
}

fn load() -> Result<Loaded, String> {
    let recipes = recipe::load_all(Path::new(RECIPES))
        .map_err(|error| format!("Couldn't read the package recipes in {RECIPES}: {error}"))?;
    let listed = Command::new("autark-pkg")
        .arg("list")
        .output()
        .map_err(|error| error.to_string())
        .and_then(|output| {
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).into_owned())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
            }
        });
    let (installed, unknown) = match listed {
        Ok(text) => (parse_installed(&text), None),
        Err(error) => (BTreeMap::new(), Some(error)),
    };
    Ok(Loaded {
        features: features(&recipes, &installed),
        unknown,
    })
}

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Optional tools", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.append(&body);
    ui::status_at_top(&column, &status);
    refresh(&body, &status);
    page.upcast()
}

/// Fills `body` again from the recipes and what's installed.
fn refresh(body: &gtk::Box, status: &gtk::Label) {
    let (body, status) = (body.clone(), status.clone());
    glib::spawn_future_local(async move {
        let loaded = gtk::gio::spawn_blocking(load)
            .await
            .unwrap_or_else(|_| Err("Couldn't read the features.".to_owned()));
        ui::clear(&body);
        match loaded {
            Err(error) => ui::unavailable(&body, &error),
            Ok(loaded) => show(&body, &status, &loaded),
        }
    });
}

fn show(body: &gtk::Box, status: &gtk::Label, loaded: &Loaded) {
    if loaded.features.is_empty() {
        ui::unavailable(body, "No recipe declares itself an optional feature yet.");
        return;
    }
    let can_change = loaded.unknown.is_none();
    body.append(&picture(&loaded.features, can_change));
    if let Some(error) = &loaded.unknown {
        let again = ui::button("Try again", {
            let (body, status) = (body.clone(), status.clone());
            move |_| refresh(&body, &status)
        });
        again.set_widget_name("tools:retry");
        let notice = ui::notice(
            "Couldn't tell what is installed",
            Some("Try again in a moment. Nothing was changed."),
            Some(&again),
        );
        // What went wrong, for whoever looks.
        notice.set_tooltip_text(Some(&format!("autark-pkg list: {error}")));
        body.append(&notice);
    }

    let presets = ui::group();
    for preset in &PRESETS {
        let missing = preset.to_install(&loaded.features);
        let label = match missing.len() {
            0 => "Installed".to_owned(),
            1 => "Install 1".to_owned(),
            n => format!("Install {n}"),
        };
        let apply = ui::button(&label, {
            let (body, status, missing) = (body.clone(), status.clone(), missing.clone());
            move |button| change(button, None, "install", &missing, &body, &status)
        });
        apply.set_sensitive(!missing.is_empty());
        apply.set_tooltip_text(Some(&preset.says(&loaded.features)));
        presets.append(&ui::row(preset.name, Some(preset.note), &apply));
    }
    let section = ui::section("Presets", None, &presets);
    section.set_widget_name("tools:presets");
    section.set_sensitive(can_change);
    body.append(&section);
    // Without the list, what each row would do is a guess.
    if !can_change {
        return;
    }

    for (group, members) in grouped(&loaded.features) {
        let list = ui::group();
        for feature in members {
            list.append(&feature_row(feature, body, status));
        }
        body.append(&ui::section(group, None, &list));
    }
}

fn feature_row(feature: &Feature, body: &gtk::Box, status: &gtk::Label) -> gtk::Box {
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let mut tags = chips(feature);
    // The background cost stands last, by the button; what it may use before it.
    if feature.idle_cost.is_some() {
        tags.rotate_left(1);
    }
    for chip in tags {
        let label = gtk::Label::new(Some(&chip.text));
        label.add_css_class("chip");
        label.set_valign(gtk::Align::Center);
        if chip.notable {
            label.add_css_class("notable");
        }
        end.append(&label);
    }
    let (verb, caption) = if feature.installed.is_some() {
        ("remove", "Remove")
    } else {
        ("install", "Install")
    };
    let (title, line) = words(feature);
    let button = ui::button(caption, {
        let (name, body, status) = (feature.name.clone(), body.clone(), status.clone());
        let called = title.to_owned();
        move |button| {
            if verb == "install" {
                let names = std::slice::from_ref(&name);
                return change(button, Some(&called), verb, names, &body, &status);
            }
            let (from, name, body, status) =
                (button.clone(), name.clone(), body.clone(), status.clone());
            let title = called.clone();
            privileged::confirm(
                button,
                &format!("Remove {called}?"),
                &format!(
                    "This takes the {name} package off this laptop. You can install it again here."
                ),
                "Remove",
                move || change(&from, Some(&title), verb, &[name], &body, &status),
            );
        }
    });
    button.set_widget_name(&format!("{verb}:{}", feature.name));
    ui::name(&button, &format!("{caption} {title}"));
    end.append(&button);
    let tile = ui::tile(32, |palette| &palette.sys_indigo, glyph(&feature.name));
    let line = Some(line.as_str()).filter(|line| !line.is_empty());
    let row = ui::item(&tile, title, line, Some(end.upcast_ref()));
    row.set_tooltip_text(Some(&package(feature)));
    row
}

/// Installs or removes `names` through the helper, then reads the list again. `called` is the feature a named button
/// is about, so its name follows its words.
fn change(
    button: &gtk::Button,
    called: Option<&str>,
    verb: &'static str,
    names: &[String],
    body: &gtk::Box,
    status: &gtk::Label,
) {
    button.set_sensitive(false);
    let doing = if verb == "install" {
        "Installing"
    } else {
        "Removing"
    };
    button.set_label(&format!("{doing}…"));
    if let Some(called) = called {
        ui::name(button, &format!("{doing} {called}"));
    }
    if let Some(row) = button.parent().and_then(|end| end.parent())
        && called.is_some()
    {
        row.add_css_class("found");
    }
    for name in names {
        if let Some(tile) = named(body.upcast_ref(), &format!("tool:{name}")) {
            busy(&tile);
        }
    }
    let (body, status) = (body.clone(), status.clone());
    let parent = button.root().and_downcast::<gtk::Window>();
    let reason = format!("{verb} {}", names.join(", "));
    run_batches(parent, verb, reason, batches(names), move |outcome| {
        match outcome {
            Ok(()) => status.set_visible(false),
            Err(error) => {
                status.set_label(&error);
                status.set_visible(true);
            }
        }
        refresh(&body, &status);
    });
}

/// Sends each batch to the helper in turn (the password is remembered between them), stopping at the first failure.
fn run_batches(
    parent: Option<gtk::Window>,
    verb: &'static str,
    reason: String,
    batches: Vec<Vec<String>>,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    let mut batches = batches.into_iter();
    let Some(first) = batches.next() else {
        done(Ok(()));
        return;
    };
    let mut args = vec![format!("pkg-{verb}")];
    args.extend(first);
    let rest: Vec<Vec<String>> = batches.collect();
    let (again, reason_again) = (parent.clone(), reason.clone());
    privileged::run(
        parent.as_ref(),
        &reason,
        args,
        None,
        move |outcome| match outcome {
            Ok(_) => run_batches(again, verb, reason_again, rest, done),
            Err(error) => done(Err(error)),
        },
    );
}

/// The widget called `name` under `root`.
fn named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if root.widget_name() == name {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        if let Some(found) = named(&next, name) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

/// The tools as tiles, six to a line: filled when installed.
fn picture(features: &[Feature], known: bool) -> gtk::Overlay {
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 12);
    lines.set_valign(gtk::Align::Center);
    lines.set_margin_top(24);
    lines.set_margin_bottom(20);
    for some in features.chunks(6) {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 30);
        line.set_halign(gtk::Align::Center);
        for feature in some {
            line.append(&tool(feature, known && feature.installed.is_some()));
        }
        lines.append(&line);
    }
    let frame = live::picture(live::LINE);
    frame.add_overlay(&lines);
    // More tools than two lines make a higher picture.
    frame.set_measure_overlay(&lines, true);
    frame
}

/// One tool in the picture. With the class `installing` a piece of its edge runs round (`busy`).
fn tool(feature: &Feature, installed: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(64)
        .content_height(64)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    area.set_widget_name(&format!("tool:{}", feature.name));
    if installed {
        area.add_css_class("installed");
    }
    theme::redraw_on_change(&area);
    let glyph = glyph(&feature.name);
    area.set_draw_func(move |area, cr, width, _| {
        let look = theme::look();
        let (size, radius) = (f64::from(width), 14.0);
        let installed = area.has_css_class("installed");
        let fill = if installed {
            &look.palette.accent
        } else {
            &look.palette.bubble
        };
        square(cr, 0.0, size, radius);
        live::source(cr, fill);
        let _ = cr.fill();
        if area.has_css_class("installing") {
            // Round the edge once in 1.6 s; it rests where it is under Reduce motion.
            let turned = area
                .frame_clock()
                .filter(|_| motion::enabled())
                .map_or(0.0, |clock| (clock.frame_time() as f64 / 1.6e6).fract());
            let inner = radius - 1.5;
            let round = 4.0 * (size - 3.0 - 2.0 * inner) + std::f64::consts::TAU * inner;
            square(cr, 1.5, size - 3.0, inner);
            cr.set_dash(&[0.6 * round, 0.4 * round], -turned * round);
            live::source(cr, &look.palette.accent);
            cr.set_line_width(3.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        let sign = 24.0;
        cr.translate((size - sign) / 2.0, (size - sign) / 2.0);
        let ink = if installed {
            &look.palette.knob
        } else {
            &look.palette.text
        };
        live::source(cr, ink);
        icon::stroke(cr, glyph, sign);
    });
    area
}

/// A rounded square `side` wide, `inset` from the corner.
fn square(cr: &gtk::cairo::Context, inset: f64, side: f64, radius: f64) {
    let quarter = std::f64::consts::FRAC_PI_2;
    let (near, far) = (inset + radius, inset + side - radius);
    cr.new_path();
    cr.arc(far, near, radius, -quarter, 0.0);
    cr.arc(far, far, radius, 0.0, quarter);
    cr.arc(near, far, radius, quarter, 2.0 * quarter);
    cr.arc(near, near, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

/// Marks a tool as being put in or taken out, and keeps its edge running while it is.
fn busy(tile: &gtk::Widget) {
    tile.add_css_class("installing");
    tile.queue_draw();
    if !motion::enabled() {
        return;
    }
    let weak = tile.downgrade();
    motion::Drive::default().start(tile, move |_| {
        weak.upgrade().is_some_and(|tile| {
            tile.queue_draw();
            motion::enabled()
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: &str, extra: &str) -> (String, Recipe) {
        let text = format!(
            "name={name}\nversion=1\ndescription=\"The {name}\"\nsource=()\nchecksums=()\n{extra}\n\nbuild() {{\n:\n}}\n"
        );
        (
            name.to_owned(),
            Recipe::parse(&text, &format!("{name}.sh")).unwrap(),
        )
    }

    fn recipes() -> BTreeMap<String, Recipe> {
        [
            recipe("glibc", ""),
            recipe("ocr", "group=Capture\nidle_cost=none\npermissions=(files)"),
            recipe(
                "recorder",
                "group=Capture\nidle_cost=medium\npermissions=(microphone screen)",
            ),
            recipe("clip", "group=Clipboard\nidle_cost=low"),
            recipe("sync", "group=Clipboard\npermissions=(network)"),
        ]
        .into()
    }

    fn installed(names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|n| ((*n).to_owned(), "1-1".to_owned()))
            .collect()
    }

    #[test]
    fn only_recipes_with_a_group_are_features_in_group_order() {
        let list = features(&recipes(), &installed(&["glibc", "ocr"]));
        let names: Vec<_> = list.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["ocr", "recorder", "clip", "sync"]);
        assert_eq!(list[0].installed.as_deref(), Some("1-1"));
        assert_eq!(list[1].installed, None);
        let groups = grouped(&list);
        assert_eq!(
            groups
                .iter()
                .map(|(g, m)| (*g, m.len()))
                .collect::<Vec<_>>(),
            [("Capture", 2), ("Clipboard", 2)]
        );
    }

    #[test]
    fn chips_come_from_the_recipe_and_only_from_it() {
        let list = features(&recipes(), &BTreeMap::new());
        let chips_of = |name: &str| {
            chips(list.iter().find(|f| f.name == name).unwrap())
                .into_iter()
                .map(|c| (c.text, c.notable))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            chips_of("ocr"),
            [
                ("No background use".to_owned(), false),
                ("Uses your files".to_owned(), true)
            ]
        );
        assert_eq!(
            chips_of("recorder"),
            [
                ("Some background use".to_owned(), true),
                ("Uses the microphone".to_owned(), true),
                ("Sees your screen".to_owned(), true)
            ]
        );
        assert_eq!(
            chips_of("clip"),
            [("Light background use".to_owned(), false)]
        );
        // No idle_cost in the recipe: no cost chip, not an invented one.
        assert_eq!(chips_of("sync"), [("Uses the network".to_owned(), true)]);
    }

    #[test]
    fn a_feature_is_said_in_plain_words_and_a_preset_says_what_it_adds() {
        let list = features(
            &[
                recipe("tesseract", "group=Capture\nidle_cost=none"),
                recipe("cuda-nvrtc", "group=Graphics\nidle_cost=none"),
                recipe("unheard-of", "group=Graphics\nidle_cost=high"),
            ]
            .into(),
            &installed(&["tesseract"]),
        );
        assert_eq!(
            words(&list[0]),
            (
                "Copy text from screenshots",
                "Reads English text in a picture you capture".to_owned()
            )
        );
        assert_eq!(words(&list[2]), ("unheard-of", "The unheard-of".to_owned()));
        // The package's name is on the row's tip.
        assert_eq!(package(&list[0]), "Package tesseract, version 1-1");
        assert_eq!(
            PRESETS[2].says(&list),
            "Every optional tool. Adds: NVIDIA support for hashcat, unheard-of."
        );
        let all = features(
            &[recipe("bat", "group=Terminal\nidle_cost=none")].into(),
            &installed(&["bat"]),
        );
        assert!(PRESETS[0].says(&all).ends_with("You have all of these."));
    }

    #[test]
    fn presets_install_what_the_metadata_selects_and_is_missing() {
        let list = features(&recipes(), &installed(&["clip"]));
        let plan = |preset: usize| PRESETS[preset].to_install(&list);
        assert_eq!(plan(0), ["ocr"], "idle_cost=none only");
        assert_eq!(plan(1), ["ocr"], "clip is low but already installed");
        assert_eq!(plan(2), ["ocr", "recorder", "sync"]);
        // A feature with no idle_cost is in no cost-based preset.
        assert!(!plan(0).contains(&"sync".to_owned()) && !plan(1).contains(&"sync".to_owned()));
        let all = features(&recipes(), &installed(&["ocr", "recorder", "clip", "sync"]));
        assert!(PRESETS[2].to_install(&all).is_empty());
    }

    #[test]
    fn long_lists_go_in_batches_the_helper_takes() {
        let names: Vec<String> = (0..70).map(|n| format!("tool{n}")).collect();
        let sizes: Vec<usize> = batches(&names).iter().map(Vec::len).collect();
        assert_eq!(sizes, [32, 32, 6]);
        assert_eq!(batches(&names).concat(), names);
        assert!(batches(&[]).is_empty());
    }

    #[test]
    fn reads_autark_pkg_list() {
        let text = "bash 5.3-1\nocr 1.0-2 (held)\n\n  \njunk\n";
        assert_eq!(
            parse_installed(text),
            BTreeMap::from([
                ("bash".to_owned(), "5.3-1".to_owned()),
                ("ocr".to_owned(), "1.0-2".to_owned())
            ])
        );
    }

    #[test]
    fn the_door_to_the_tools_says_how_many_are_installed() {
        let loaded = |unknown: Option<&str>| Loaded {
            features: features(&recipes(), &installed(&["glibc", "ocr", "sync"])),
            unknown: unknown.map(str::to_owned),
        };
        assert_eq!(
            installed_said(&loaded(None)).as_deref(),
            Some("2 installed")
        );
        // Not known is not nought: the door says nothing.
        assert_eq!(installed_said(&loaded(Some("no autark-pkg"))), None);
    }

    fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(next) = child {
            found.extend(all_under(&next));
            child = next.next_sibling();
        }
        found
    }

    fn named(root: &gtk::Box, name: &str) -> Option<gtk::Widget> {
        all_under(root.upcast_ref())
            .into_iter()
            .find(|widget| widget.widget_name() == name)
    }

    fn said(root: &gtk::Box) -> String {
        all_under(root.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn shown(loaded: &Loaded) -> (gtk::Window, gtk::Box) {
        gtk::init().expect("a display");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let holder = gtk::Window::new();
        holder.set_child(Some(&body));
        holder.present();
        show(&body, &ui::note(""), loaded);
        (holder, body)
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn when_what_is_installed_is_unknown_it_offers_to_try_again() {
        let (_holder, body) = shown(&Loaded {
            features: features(&recipes(), &BTreeMap::new()),
            unknown: Some("no autark-pkg".to_owned()),
        });
        let said = said(&body);
        assert!(said.contains("Couldn't tell what is installed"), "{said}");
        assert!(
            said.contains("Try again in a moment. Nothing was changed."),
            "{said}"
        );
        assert!(named(&body, "tools:retry").is_some());
        let presets = named(&body, "tools:presets").expect("the presets");
        assert!(!presets.is_sensitive());
        // Nothing is offered to install or remove on a guess.
        assert!(named(&body, "install:ocr").is_none(), "{said}");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn installing_marks_its_tile_in_the_picture() {
        let (_holder, body) = shown(&Loaded {
            features: features(&recipes(), &installed(&["clip"])),
            unknown: None,
        });
        let tile = |name: &str| named(&body, &format!("tool:{name}")).expect("a tile");
        assert!(tile("clip").has_css_class("installed"));
        assert!(!tile("ocr").has_css_class("installed"));
        assert!(!tile("ocr").has_css_class("installing"));
        let install = named(&body, "install:ocr")
            .and_downcast::<gtk::Button>()
            .expect("Install");
        install.emit_clicked();
        assert_eq!(install.label().as_deref(), Some("Installing…"));
        assert!(tile("ocr").has_css_class("installing"));
        assert!(!tile("clip").has_css_class("installing"));
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn removing_a_feature_asks_first_even_with_the_password_remembered() {
        gtk::init().expect("a display");
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        privileged::fake_helper({
            let calls = calls.clone();
            move |args, _| {
                calls.borrow_mut().push(args.to_vec());
                Ok(String::new())
            }
        });
        let status = ui::note("");
        // A change made just before, so the password is remembered.
        privileged::run(None, "test", vec!["ntp".into()], None, |_| {});
        privileged::answer_prompt(Some("password"));
        calls.borrow_mut().clear();
        let feature = features(&recipes(), &installed(&["ocr"])).remove(0);
        let row = feature_row(
            &feature,
            &gtk::Box::new(gtk::Orientation::Vertical, 0),
            &status,
        );
        let remove = row
            .last_child()
            .and_then(|end| end.last_child())
            .and_downcast::<gtk::Button>()
            .expect("Remove");
        let pump = || while glib::MainContext::default().iteration(false) {};
        remove.emit_clicked();
        pump();
        assert!(calls.borrow().is_empty(), "nothing removed yet");
        let (_, ok, _) = privileged::take_question().expect("a question");
        ok.emit_clicked();
        pump();
        assert_eq!(*calls.borrow(), [["pkg-remove", "ocr"]]);
    }
}

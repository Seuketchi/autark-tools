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

use autark_pkg::recipe::{self, IdleCost, Recipe};
use gtk::glib;
use gtk::prelude::*;

use crate::{privileged, ui};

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
        // The package name stays in sight, to look it up or remove it by hand.
        Some((name, title, line)) => (title, format!("{line} · {name}")),
        None => (&feature.name, feature.description.clone()),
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

/// The recipes and what's installed, read off the main thread.
struct Loaded {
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
    column.append(&ui::title(
        "Features",
        Some("Optional tools you can add or remove. The tags say what each does in the background and what it may use."),
    ));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.append(&body);
    ui::status_at_top(&column, &status);
    style();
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
    if let Some(error) = &loaded.unknown {
        ui::unavailable(
            body,
            &format!("Couldn't tell what is installed (autark-pkg list: {error})."),
        );
    }
    if loaded.features.is_empty() {
        ui::unavailable(body, "No recipe declares itself an optional feature yet.");
        return;
    }
    let can_change = loaded.unknown.is_none();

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
        apply.set_sensitive(can_change && !missing.is_empty());
        let note = preset.says(&loaded.features);
        presets.append(&ui::row(preset.name, Some(&note), &apply));
    }
    body.append(&ui::section("Presets", None, &presets));

    for (group, members) in grouped(&loaded.features) {
        let list = ui::group();
        for feature in members {
            list.append(&feature_row(feature, can_change, body, status));
        }
        body.append(&ui::section(group, None, &list));
    }
}

fn feature_row(
    feature: &Feature,
    can_change: bool,
    body: &gtk::Box,
    status: &gtk::Label,
) -> gtk::Box {
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for chip in chips(feature) {
        let label = gtk::Label::new(Some(&chip.text));
        label.add_css_class("chip");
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
    button.set_sensitive(can_change);
    ui::name(&button, &format!("{caption} {title}"));
    end.append(&button);
    let note = match (&feature.installed, line.is_empty()) {
        (Some(version), false) => format!("{line} · installed {version}"),
        (Some(version), true) => format!("Installed {version}"),
        (None, _) => line,
    };
    ui::row(
        title,
        Some(&note).filter(|n| !n.is_empty()).map(String::as_str),
        &end,
    )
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

/// The chips' look, which `settings.css` doesn't have: a quiet pill, stronger when it's worth a look.
fn style() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(
            ".chip { font-size: 11px; padding: 1px 8px; border-radius: 999px; background: alpha(currentColor, 0.08); opacity: 0.75; }\n\
             .chip.notable { background: alpha(currentColor, 0.16); opacity: 1; }",
        );
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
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
                "Reads English text in a picture you capture · tesseract".to_owned()
            )
        );
        assert_eq!(words(&list[2]), ("unheard-of", "The unheard-of".to_owned()));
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
            true,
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

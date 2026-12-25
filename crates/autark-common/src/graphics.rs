//! Which graphics an app starts on. The NVIDIA card is on for every app; `graphics.toml` turns it off for one app or
//! for all of them:
//!
//! ```toml
//! default = "card"          # "integrated": no app starts on the card
//! [apps]
//! "firefox.desktop" = false
//! ```
//!
//! The choice is made as an app starts (see [`crate::launch::launch_app`]), so an app that is open keeps what it was
//! started with.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::launch::{Request, parse_scope_name};

const NAME: &str = "graphics";

/// What `/usr/bin/prime-run` sets, with Mesa's EGL after NVIDIA's so that a program the card cannot draw still starts.
const CARD: [(&str, &str); 7] = [
    ("__NV_PRIME_RENDER_OFFLOAD", "1"),
    (
        "__EGL_VENDOR_LIBRARY_FILENAMES",
        "/usr/share/autark/nvidia/10_nvidia.json:/usr/share/glvnd/egl_vendor.d/50_mesa.json",
    ),
    (
        "VK_ADD_DRIVER_FILES",
        "/usr/share/autark/nvidia/nvidia_icd.json",
    ),
    (
        "VK_ADD_IMPLICIT_LAYER_PATH",
        "/usr/share/autark/nvidia/implicit_layer.d",
    ),
    ("__VK_LAYER_NV_optimus", "NVIDIA_only"),
    ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
    ("WGPU_POWER_PREF", "high"),
];
/// What a Flatpak is told: it drops the paths from its environment and has the card's files inside.
const SANDBOXED: [&str; 3] = [
    "__NV_PRIME_RENDER_OFFLOAD",
    "__VK_LAYER_NV_optimus",
    "__GLX_VENDOR_LIBRARY_NAME",
];

/// The owner's switches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Choices {
    default: Graphics,
    apps: BTreeMap<String, bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Graphics {
    #[default]
    Card,
    Integrated,
}

/// One switch thrown.
#[derive(Clone, Copy, Debug)]
pub enum Change<'a> {
    Main(bool),
    /// The app with this desktop id.
    App(&'a str, bool),
}

impl Choices {
    pub fn load() -> Self {
        crate::config::load(NAME)
    }

    /// The main switch.
    pub fn main_on(&self) -> bool {
        self.default == Graphics::Card
    }

    /// The app's own switch, which is kept while it is locked.
    pub fn app_on(&self, id: &str) -> bool {
        self.apps.get(id).copied().unwrap_or(true)
    }

    /// Whether the apps' switches do nothing: the main one is off, or the card is not ready (see [`ready`]).
    pub fn locked(&self, ready: bool) -> bool {
        !ready || !self.main_on()
    }

    /// Whether the app starts on the card.
    pub fn on_card(&self, id: &str, ready: bool) -> bool {
        !self.locked(ready) && self.app_on(id)
    }
}

/// Whether the card can be used: its driver is loaded and Autark's files for it are there. Looking does not wake it.
pub fn ready() -> bool {
    ready_in(Path::new("/"))
}

fn ready_in(root: &Path) -> bool {
    ["dev/nvidiactl", "usr/share/autark/nvidia/10_nvidia.json"]
        .iter()
        .all(|file| root.join(file).exists())
}

fn variables(card: bool) -> &'static [(&'static str, &'static str)] {
    if card {
        &CARD
    } else {
        &[("WGPU_POWER_PREF", "low")]
    }
}

/// Makes `request` start its program on the card or off it. The environment it would get, its own or this process's,
/// has the card's variables set or taken out; off the card a leading `prime-run` goes too, which would set them again.
pub fn prepare(request: &mut Request, card: bool) {
    let env = request
        .env
        .get_or_insert_with(|| std::env::vars_os().collect());
    env.retain(|(name, _)| !CARD.iter().any(|(set, _)| name == set));
    env.extend(
        variables(card)
            .iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
    let argv = &mut request.argv;
    if !card && argv.len() > 1 && named(&argv[0], "prime-run") {
        argv.remove(0);
    }
    // A Flatpak takes the variables as options of its `run`.
    if argv.first().is_some_and(|first| named(first, "flatpak"))
        && let Some(run) = argv
            .iter()
            .skip(1)
            .position(|arg| !arg.as_encoded_bytes().starts_with(b"-"))
            .map(|at| at + 1)
        && argv[run] == "run"
    {
        let options: Vec<OsString> = if card {
            CARD.iter()
                .filter(|(name, _)| SANDBOXED.contains(name))
                .map(|(name, value)| format!("--env={name}={value}").into())
                .collect()
        } else {
            // Vulkan in a sandbox can see the card with no variable at all.
            vec!["--env=__VK_LAYER_NV_optimus=non_NVIDIA_only".into()]
        };
        argv.splice(run + 1..run + 1, options);
    }
}

fn named(program: &OsStr, name: &str) -> bool {
    Path::new(program).file_name() == Some(OsStr::new(name))
}

/// An installed app, as the switches list it.
pub struct App {
    /// The desktop id its switch is kept under.
    pub id: String,
    pub name: String,
    pub icon: Option<gio::Icon>,
    pub exec: String,
    /// Whether what is started in it takes its choice along.
    pub terminal: bool,
}

/// The installed apps that have a place in menus, by name.
pub fn apps() -> Vec<App> {
    use gio::prelude::{AppInfoExt, Cast};
    let mut apps: Vec<App> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter_map(|app| {
            let entry = app.downcast_ref::<gio_unix::DesktopAppInfo>();
            let terminal = entry
                .and_then(|entry| entry.categories())
                .is_some_and(|all| all.split(';').any(|one| one == "TerminalEmulator"));
            Some(App {
                id: app.id()?.into(),
                name: app.display_name().into(),
                icon: app.icon(),
                exec: app
                    .commandline()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                terminal,
            })
        })
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// Whether the app with this desktop id starts on the card, as things are now.
pub fn on_card(id: &str) -> bool {
    Choices::load().on_card(id, ready())
}

/// [`prepare`] for an app that GIO starts itself, through `context`.
pub fn prepare_context(context: &gio::AppLaunchContext, card: bool) {
    use gio::prelude::AppLaunchContextExt;
    for (name, _) in CARD {
        context.unsetenv(name);
    }
    for (name, value) in variables(card) {
        context.setenv(name, value);
    }
}

/// The words of an `Exec` line, without their quotes: enough to tell which program it runs.
fn words(exec: &str) -> impl Iterator<Item = &str> {
    exec.split_whitespace().map(|word| word.trim_matches('"'))
}

/// The file name of the program an `Exec` line runs, past `env`, its assignments and `prime-run`.
fn program(exec: &str) -> Option<&str> {
    words(exec)
        .filter(|word| !word.contains('='))
        .filter_map(|word| Path::new(word).file_name()?.to_str())
        .find(|name| !matches!(*name, "env" | "prime-run"))
}

/// Whether the entry asks for the card itself, with `prime-run`.
pub fn asks_for_card(exec: &str) -> bool {
    words(exec)
        .next()
        .is_some_and(|first| named(OsStr::new(first), "prime-run"))
}

/// The apps open in a scope of their own, by the scope's app name, and whether each was started on the card: read from
/// the environment its first process was started with, under `proc` (`/proc`). Nothing here touches the card.
pub fn open_apps(proc: &Path) -> HashMap<String, bool> {
    let mut first: HashMap<String, u32> = HashMap::new();
    let processes = std::fs::read_dir(proc).into_iter().flatten().flatten();
    for pid in processes.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok()) {
        let Ok(cgroup) = std::fs::read_to_string(proc.join(pid.to_string()).join("cgroup")) else {
            continue;
        };
        let unit = cgroup.trim_end().rsplit('/').next().unwrap_or_default();
        if let Some(scope) = parse_scope_name(unit) {
            let lowest = first.entry(scope.app).or_insert(pid);
            *lowest = pid.min(*lowest);
        }
    }
    first
        .into_iter()
        .filter_map(|(app, pid)| {
            let environ = std::fs::read(proc.join(pid.to_string()).join("environ")).ok()?;
            let card = environ
                .split(|byte| *byte == 0)
                .any(|line| line == b"__NV_PRIME_RENDER_OFFLOAD=1");
            Some((app, card))
        })
        .collect()
}

/// Whether the app with this id and `Exec` line, if it is among the `open` ones, was started on the card.
pub fn started_on_card(open: &HashMap<String, bool>, id: &str, exec: &str) -> Option<bool> {
    let name = id.strip_suffix(".desktop").unwrap_or(id);
    // A shortcut names the scope after the program, which is not always the entry's name.
    open.get(name)
        .or_else(|| open.get(program(exec)?))
        .copied()
}

/// The entry a shortcut's `--app name` means: the one of that name, else the one that runs that program.
fn entry_for(name: &str, entries: &[(String, String)]) -> Option<String> {
    let file = format!("{name}.desktop");
    entries
        .iter()
        .find(|(id, _)| *id == file || id == name)
        .or_else(|| entries.iter().find(|(_, exec)| program(exec) == Some(name)))
        .map(|(id, _)| id.clone())
}

/// [`entry_for`] among the installed entries.
pub fn installed_entry(name: &str) -> Option<String> {
    use gio::prelude::AppInfoExt;
    let entries: Vec<(String, String)> = gio::AppInfo::all()
        .into_iter()
        .filter_map(|app| {
            let exec = app.commandline()?.to_string_lossy().into_owned();
            Some((app.id()?.into(), exec))
        })
        .collect();
    entry_for(name, &entries)
}

/// Writes a switch into the user's `graphics.toml`.
pub fn save(change: Change) -> Result<(), String> {
    save_in(&crate::config::paths(NAME), change)
}

/// [`save`] with the files named, the user's then the system's: the rest of the file stays, a user's file that is not
/// there yet starts from the system's, since it replaces it, and one that does not parse is left as it is.
fn save_in(paths: &[PathBuf], change: Change) -> Result<(), String> {
    let user = paths.first().ok_or("no folder for graphics.toml")?;
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", user.display());
    let text = match std::fs::read_to_string(user) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => paths
            .get(1)
            .and_then(|system| std::fs::read_to_string(system).ok())
            .unwrap_or_default(),
        Err(error) => return Err(failed(&error)),
    };
    let mut document: DocumentMut = text.parse().map_err(|error| failed(&error))?;
    match change {
        Change::Main(on) => document["default"] = value(if on { "card" } else { "integrated" }),
        // On is the default, so only an app that is off has a line.
        Change::App(id, true) => {
            if let Some(apps) = document.get_mut("apps").and_then(Item::as_table_like_mut) {
                apps.remove(id);
            }
        }
        Change::App(id, false) => {
            if document.get("apps").and_then(Item::as_table_like).is_none() {
                document.insert("apps", Item::Table(Table::new()));
            }
            document["apps"][id] = value(false);
        }
    }
    if let Some(folder) = user.parent() {
        std::fs::create_dir_all(folder).map_err(|error| failed(&error))?;
    }
    // Written beside it and moved over, so that a launch never reads half a file.
    let next = user.with_extension("toml.new");
    std::fs::write(&next, document.to_string())
        .and_then(|()| std::fs::rename(&next, user))
        .map_err(|error| failed(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(text: &str) -> Choices {
        toml::from_str(text).expect("graphics.toml")
    }

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect()
    }

    fn var<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
        request
            .env
            .as_ref()?
            .iter()
            .find(|(found, _)| found == name)
            .and_then(|(_, value)| value.to_str())
    }

    fn argv(request: &Request) -> Vec<&str> {
        request.argv.iter().filter_map(|arg| arg.to_str()).collect()
    }

    /// A folder of the test's own, empty.
    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("autark-graphics-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    #[test]
    fn the_card_is_on_by_default_and_for_an_app_nothing_is_said_about() {
        let choices = Choices::default();
        assert!(choices.main_on() && !choices.locked(true));
        assert!(choices.on_card("never-heard-of.desktop", true));
    }

    #[test]
    fn an_app_turned_off_leaves_the_others_on() {
        let choices = choices("[apps]\n\"firefox.desktop\" = false\n");
        assert!(!choices.on_card("firefox.desktop", true));
        assert!(!choices.app_on("firefox.desktop"));
        assert!(choices.on_card("kiln.desktop", true));
    }

    #[test]
    fn switches_are_locked_and_kept_when_the_main_one_is_off_or_the_card_is_missing() {
        let off = choices("default = \"integrated\"\n[apps]\n\"notes.desktop\" = false\n");
        assert!(!off.main_on() && off.locked(true));
        assert!(!off.on_card("kiln.desktop", true));
        assert!(off.app_on("kiln.desktop") && !off.app_on("notes.desktop"));
        let on = Choices::default();
        assert!(on.locked(false) && on.app_on("kiln.desktop"));
        assert!(!on.on_card("kiln.desktop", false));
    }

    #[test]
    fn the_card_is_ready_with_its_driver_loaded_and_its_files_there() {
        let root = folder("ready");
        assert!(!ready_in(&root));
        std::fs::create_dir_all(root.join("dev")).unwrap();
        std::fs::write(root.join("dev/nvidiactl"), "").unwrap();
        assert!(!ready_in(&root));
        std::fs::create_dir_all(root.join("usr/share/autark/nvidia")).unwrap();
        std::fs::write(root.join("usr/share/autark/nvidia/10_nvidia.json"), "").unwrap();
        assert!(ready_in(&root));
    }

    #[test]
    fn on_adds_what_prime_run_sets() {
        let mut request = Request::program(["kiln"]);
        request.env = Some(vars(&[("HOME", "/home/ada"), ("WGPU_POWER_PREF", "low")]));
        prepare(&mut request, true);
        for (name, value) in CARD {
            assert_eq!(var(&request, name), Some(value), "{name}");
        }
        assert_eq!(var(&request, "HOME"), Some("/home/ada"));
        assert_eq!(request.env.as_ref().map(Vec::len), Some(CARD.len() + 1));
        assert_eq!(argv(&request), ["kiln"]);
    }

    #[test]
    fn off_takes_out_the_inherited_variables_and_prime_run() {
        let mut request = Request::program(["/usr/bin/prime-run", "solidcraft", "part.scad"]);
        let mut env = vars(&CARD);
        env.extend(vars(&[("HOME", "/home/ada")]));
        request.env = Some(env);
        prepare(&mut request, false);
        assert_eq!(
            request.env,
            Some(vars(&[("HOME", "/home/ada"), ("WGPU_POWER_PREF", "low")]))
        );
        assert_eq!(argv(&request), ["solidcraft", "part.scad"]);
    }

    #[test]
    fn on_leaves_prime_run_where_the_entry_has_it() {
        let mut request = Request::program(["prime-run", "solidcraft"]);
        prepare(&mut request, true);
        assert_eq!(argv(&request), ["prime-run", "solidcraft"]);
    }

    #[test]
    fn a_request_with_this_process_environment_gets_one_of_its_own() {
        let mut request = Request::program(["kiln"]);
        prepare(&mut request, true);
        let path = std::env::var("PATH").expect("a PATH");
        assert_eq!(var(&request, "PATH"), Some(path.as_str()));
        assert_eq!(var(&request, "__NV_PRIME_RENDER_OFFLOAD"), Some("1"));
    }

    /// A Flatpak drops the paths from its environment and has the card's files inside.
    #[test]
    fn a_flatpak_is_told_by_options_of_its_run() {
        let flatpak = ["/usr/bin/flatpak", "run", "--branch=stable", "org.kicad.KiCad"];
        let mut on = Request::program(flatpak);
        prepare(&mut on, true);
        assert_eq!(
            argv(&on),
            [
                "/usr/bin/flatpak",
                "run",
                "--env=__NV_PRIME_RENDER_OFFLOAD=1",
                "--env=__VK_LAYER_NV_optimus=NVIDIA_only",
                "--env=__GLX_VENDOR_LIBRARY_NAME=nvidia",
                "--branch=stable",
                "org.kicad.KiCad",
            ]
        );
        let mut off = Request::program(flatpak);
        prepare(&mut off, false);
        assert_eq!(
            argv(&off)[1..3],
            ["run", "--env=__VK_LAYER_NV_optimus=non_NVIDIA_only"]
        );
        assert_eq!(var(&off, "__VK_LAYER_NV_optimus"), None);
    }

    #[test]
    fn a_launch_context_is_set_the_same_way() {
        use gio::prelude::AppLaunchContextExt;
        let context = gio::AppLaunchContext::new();
        let has = |line: &str| context.environment().iter().any(|found| found == line);
        prepare_context(&context, true);
        assert!(has("__GLX_VENDOR_LIBRARY_NAME=nvidia") && has("WGPU_POWER_PREF=high"));
        prepare_context(&context, false);
        assert!(!has("__GLX_VENDOR_LIBRARY_NAME=nvidia") && has("WGPU_POWER_PREF=low"));
    }

    #[test]
    fn an_entry_that_runs_prime_run_asks_for_the_card() {
        assert!(asks_for_card("prime-run solidcraft %f"));
        assert!(asks_for_card("/usr/bin/prime-run solidcraft"));
        assert!(!asks_for_card("solidcraft --prime-run"));
        assert!(!asks_for_card(""));
    }

    #[test]
    fn open_apps_are_read_from_the_first_process_of_each_scope() {
        let proc = folder("proc");
        let process = |pid: u32, unit: &str, environ: &str| {
            let folder = proc.join(pid.to_string());
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("cgroup"), format!("0::/user.slice/app.slice/{unit}\n"))
                .unwrap();
            std::fs::write(folder.join("environ"), environ).unwrap();
        };
        process(90, "app-autark-kiln-0a0b0c0d.scope", "HOME=/h\0__NV_PRIME_RENDER_OFFLOAD=1\0");
        process(120, "app-autark-kiln-0a0b0c0d.scope", "HOME=/h\0");
        process(300, "app-autark-autark\\x2dterminal-0a0b0c0d.scope", "HOME=/h\0");
        process(301, "session-1.scope", "__NV_PRIME_RENDER_OFFLOAD=1\0");
        let open = open_apps(&proc);
        assert_eq!(open.len(), 2, "{open:?}");
        assert_eq!(started_on_card(&open, "kiln.desktop", "kiln %f"), Some(true));
        // Started by its shortcut, which names the scope after the program and not the entry.
        assert_eq!(
            started_on_card(&open, "org.autark.Terminal.desktop", "autark-terminal"),
            Some(false)
        );
        assert_eq!(started_on_card(&open, "notes.desktop", "notes"), None);
    }

    #[test]
    fn a_shortcuts_app_name_is_found_among_the_entries() {
        let entries = [
            ("org.autark.Terminal.desktop", "autark-terminal"),
            ("autark-files.desktop", "autark-files %U"),
        ]
        .map(|(id, exec)| (id.to_owned(), exec.to_owned()));
        let found = |name| entry_for(name, &entries);
        assert_eq!(found("autark-files").as_deref(), Some("autark-files.desktop"));
        assert_eq!(
            found("autark-terminal").as_deref(),
            Some("org.autark.Terminal.desktop")
        );
        assert_eq!(found("autark-session"), None);
    }

    #[test]
    fn a_switch_is_saved_into_the_users_file_and_the_rest_of_it_stays() {
        let folder = folder("save");
        let user = folder.join("user/graphics.toml");
        let system = folder.join("system.toml");
        std::fs::write(&system, "# from the system\n[apps]\n\"a.desktop\" = false\n").unwrap();
        let paths = [user.clone(), system];
        let saved = || std::fs::read_to_string(&user).expect("the user's file");

        save_in(&paths, Change::App("b.desktop", false)).unwrap();
        assert!(saved().starts_with("# from the system\n"), "{}", saved());
        assert!(!choices(&saved()).app_on("a.desktop") && !choices(&saved()).app_on("b.desktop"));

        save_in(&paths, Change::App("a.desktop", true)).unwrap();
        assert!(!saved().contains("a.desktop"), "on is the default: {}", saved());

        save_in(&paths, Change::Main(false)).unwrap();
        assert!(!choices(&saved()).main_on() && !choices(&saved()).app_on("b.desktop"));
        save_in(&paths, Change::Main(true)).unwrap();
        assert!(choices(&saved()).main_on());
    }

    #[test]
    fn a_file_with_a_mistake_is_not_written_over() {
        let user = folder("broken").join("graphics.toml");
        std::fs::write(&user, "[apps\n").unwrap();
        assert!(save_in(std::slice::from_ref(&user), Change::Main(false)).is_err());
        assert_eq!(std::fs::read_to_string(&user).unwrap(), "[apps\n");
    }
}

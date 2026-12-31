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
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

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
    // A test that runs itself again with its own config brings its own card too, whatever this machine has.
    #[cfg(test)]
    if let Some(root) = std::env::var_os("AUTARK_TEST_CARD_ROOT") {
        return ready_in(Path::new(&root));
    }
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
    Choices::load().on_card(&switch_id(id), ready())
}

/// The id whose switch the app `id` goes by (see [`followed`]).
pub fn switch_id(id: &str) -> String {
    use gio::prelude::AppInfoExt;
    let entries: Vec<(String, String, bool)> = gio::AppInfo::all()
        .into_iter()
        .filter_map(|app| {
            let exec = app.commandline()?.to_string_lossy().into_owned();
            Some((app.id()?.into(), exec, app.should_show()))
        })
        .collect();
    followed(id, &entries)
}

/// [`prepare`] for a program started by its name, or for the app of that name, as that app's switch says. A name no
/// entry goes by leaves the request as it is.
pub fn prepare_named(request: &mut Request, name: &str) {
    if let Some(id) = installed_entry(name) {
        prepare(request, on_card(&id));
    }
}

/// Runs `start` with `context` set as [`prepare_context`] sets it.
pub fn with_context<T>(
    context: &gio::AppLaunchContext,
    card: bool,
    start: impl FnOnce() -> T,
) -> T {
    use gio::prelude::AppLaunchContextExt;
    // The caller's context is put back after: it may be used again, for another app.
    let had = context.environment();
    prepare_context(context, card);
    let out = start();
    for (name, _) in CARD {
        let value = had.iter().find_map(|line| {
            let bytes = line.as_encoded_bytes().strip_prefix(name.as_bytes())?;
            bytes.strip_prefix(b"=")
        });
        match value {
            Some(value) => context.setenv(name, OsStr::from_bytes(value)),
            None => context.unsetenv(name),
        }
    }
    out
}

/// [`prepare`] for an app that GIO starts itself, through `context`, which is changed (see [`with_context`]).
fn prepare_context(context: &gio::AppLaunchContext, card: bool) {
    use gio::prelude::AppLaunchContextExt;
    for (name, _) in CARD {
        context.unsetenv(name);
    }
    for (name, value) in variables(card) {
        context.setenv(name, value);
    }
}

/// The words of an `Exec` line, without their quotes; none when it does not split.
fn words(exec: &str) -> Vec<OsString> {
    glib::shell_parse_argv(exec).unwrap_or_default()
}

/// The program an `Exec` line runs, as it is written there, past `env`, its assignments and `prime-run`.
fn program_word(exec: &str) -> Option<OsString> {
    words(exec).into_iter().find(|word| {
        !word.as_encoded_bytes().contains(&b'=') && !named(word, "env") && !named(word, "prime-run")
    })
}

/// The file name of the program an `Exec` line runs.
fn program(exec: &str) -> Option<String> {
    let word = program_word(exec)?;
    Some(Path::new(&word).file_name()?.to_str()?.to_owned())
}

/// Whether the entry asks for the card itself, with `prime-run`.
pub fn asks_for_card(exec: &str) -> bool {
    words(exec)
        .first()
        .is_some_and(|first| named(first, "prime-run"))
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
        .or_else(|| open.get(&program(exec)?))
        .copied()
}

/// The entry a shortcut's `--app name` means: the one of that name, else the one that runs that program.
fn entry_for(name: &str, entries: &[(String, String)]) -> Option<String> {
    let file = format!("{name}.desktop");
    entries
        .iter()
        .find(|(id, _)| *id == file || id == name)
        .or_else(|| {
            entries
                .iter()
                .find(|(_, exec)| program(exec).as_deref() == Some(name))
        })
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

/// The entry whose switch `id` goes by. An entry hidden from menus is listed nowhere, so it has no switch of its own:
/// one that runs the same program as a listed entry follows that one, the one it is named after if there is one. Each
/// entry is its id, its `Exec` line and whether it is listed.
fn followed(id: &str, entries: &[(String, String, bool)]) -> String {
    let own = || id.to_owned();
    let Some((_, exec, false)) = entries.iter().find(|(found, ..)| found == id) else {
        return own();
    };
    let Some(run) = program_word(exec) else {
        return own();
    };
    // What runs another program says nothing about which app it is.
    if ["sh", "bash", "flatpak"].iter().any(|any| named(&run, any)) {
        return own();
    }
    let stem = |id: &str| id.strip_suffix(".desktop").unwrap_or(id).to_owned();
    let hidden = stem(id);
    entries
        .iter()
        .filter(|(_, exec, listed)| *listed && program_word(exec).as_ref() == Some(&run))
        .map(|(found, ..)| found)
        .max_by_key(|found| {
            let named_after = hidden.starts_with(&stem(found));
            (named_after, std::cmp::Reverse(*found))
        })
        .map_or_else(own, Clone::clone)
}

/// Writes a switch into the user's `graphics.toml`.
pub fn save(change: Change) -> Result<(), String> {
    save_in(&crate::config::paths(NAME), change)
}

/// [`save`] with the files named, the user's then the system's: the rest of the file stays, a user's file that is not
/// there yet starts from the system's, since it replaces it, and one that does not parse is left as it is.
pub fn save_in(paths: &[PathBuf], change: Change) -> Result<(), String> {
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
    // A file that parses but does not read as switches has a mistake in it too, and writing would hide or lose it.
    toml::from_str::<Choices>(&text).map_err(|error| failed(&error))?;
    match change {
        Change::Main(on) => set(
            document.as_table_mut(),
            "default",
            if on { "card" } else { "integrated" },
        ),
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
            if let Some(apps) = document.get_mut("apps").and_then(Item::as_table_like_mut) {
                set(apps, id, false);
            }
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

/// Sets `key`, keeping the comment after the value that was there.
fn set(table: &mut dyn TableLike, key: &str, new: impl Into<Value>) {
    let mut new = new.into();
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        None => {
            table.insert(key, Item::Value(new));
        }
    }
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
        let flatpak = [
            "/usr/bin/flatpak",
            "run",
            "--branch=stable",
            "org.kicad.KiCad",
        ];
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
            std::fs::write(
                folder.join("cgroup"),
                format!("0::/user.slice/app.slice/{unit}\n"),
            )
            .unwrap();
            std::fs::write(folder.join("environ"), environ).unwrap();
        };
        process(
            90,
            "app-autark-kiln-0a0b0c0d.scope",
            "HOME=/h\0__NV_PRIME_RENDER_OFFLOAD=1\0",
        );
        process(120, "app-autark-kiln-0a0b0c0d.scope", "HOME=/h\0");
        process(
            300,
            "app-autark-autark\\x2dterminal-0a0b0c0d.scope",
            "HOME=/h\0",
        );
        process(301, "session-1.scope", "__NV_PRIME_RENDER_OFFLOAD=1\0");
        let open = open_apps(&proc);
        assert_eq!(open.len(), 2, "{open:?}");
        assert_eq!(
            started_on_card(&open, "kiln.desktop", "kiln %f"),
            Some(true)
        );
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
        assert_eq!(
            found("autark-files").as_deref(),
            Some("autark-files.desktop")
        );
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
        std::fs::write(
            &system,
            "# from the system\n[apps]\n\"a.desktop\" = false\n",
        )
        .unwrap();
        let paths = [user.clone(), system];
        let saved = || std::fs::read_to_string(&user).expect("the user's file");

        save_in(&paths, Change::App("b.desktop", false)).unwrap();
        assert!(saved().starts_with("# from the system\n"), "{}", saved());
        assert!(!choices(&saved()).app_on("a.desktop") && !choices(&saved()).app_on("b.desktop"));

        save_in(&paths, Change::App("a.desktop", true)).unwrap();
        assert!(
            !saved().contains("a.desktop"),
            "on is the default: {}",
            saved()
        );

        save_in(&paths, Change::Main(false)).unwrap();
        assert!(!choices(&saved()).main_on() && !choices(&saved()).app_on("b.desktop"));
        save_in(&paths, Change::Main(true)).unwrap();
        assert!(choices(&saved()).main_on());
    }

    #[test]
    fn the_comment_after_a_switch_stays_when_it_is_thrown() {
        let user = folder("comment").join("graphics.toml");
        std::fs::write(
            &user,
            "default = \"card\" # keep me\n[apps]\n\"a.desktop\" = true # and me\n",
        )
        .unwrap();
        let paths = std::slice::from_ref(&user);
        save_in(paths, Change::Main(false)).unwrap();
        save_in(paths, Change::App("a.desktop", false)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&user).unwrap(),
            "default = \"integrated\" # keep me\n[apps]\n\"a.desktop\" = false # and me\n"
        );
    }

    #[test]
    fn a_file_that_does_not_read_as_switches_is_not_written_over() {
        let user = folder("invalid").join("graphics.toml");
        for text in [
            "default = \"intel\"\n",
            "apps = 3\n",
            "[apps]\n\"a.desktop\" = \"no\"\n",
        ] {
            std::fs::write(&user, text).unwrap();
            let paths = std::slice::from_ref(&user);
            for change in [Change::Main(true), Change::App("b.desktop", false)] {
                assert!(save_in(paths, change).is_err(), "{text}");
            }
            assert_eq!(std::fs::read_to_string(&user).unwrap(), text);
        }
    }

    #[test]
    fn an_entry_hidden_from_menus_goes_by_the_listed_one_that_runs_its_program() {
        let entry = |id: &str, exec: &str, shown| (id.to_owned(), exec.to_owned(), shown);
        let entries = [
            entry(
                "a.viewer.desktop",
                "prime-run \"/opt/My Apps/solid\" --view",
                true,
            ),
            entry("solid.desktop", "prime-run \"/opt/My Apps/solid\" %F", true),
            entry(
                "solid.links.desktop",
                "prime-run \"/opt/My Apps/solid\" --open-url %u",
                false,
            ),
            entry("other.desktop", "\"/opt/My Apps/other\"", true),
            entry("run.desktop", "sh -c solid", true),
            entry("hidden-run.desktop", "sh -c other", false),
            entry("alone.desktop", "alone", false),
        ];
        assert_eq!(followed("solid.links.desktop", &entries), "solid.desktop");
        for own in [
            "solid.desktop",
            "a.viewer.desktop",
            "hidden-run.desktop",
            "alone.desktop",
            "gone.desktop",
        ] {
            assert_eq!(followed(own, &entries), own);
        }
    }

    #[test]
    fn a_launch_context_is_left_as_the_caller_had_it() {
        use gio::prelude::AppLaunchContextExt;
        let context = gio::AppLaunchContext::new();
        context.setenv("WGPU_POWER_PREF", "mine");
        context.unsetenv("__GLX_VENDOR_LIBRARY_NAME");
        let sorted = || {
            let mut all = context.environment();
            all.sort();
            all
        };
        let before = sorted();
        let seen = with_context(&context, true, sorted);
        assert!(
            seen.iter()
                .any(|line| line == "__GLX_VENDOR_LIBRARY_NAME=nvidia")
        );
        assert!(seen.iter().any(|line| line == "WGPU_POWER_PREF=high"));
        assert_eq!(sorted(), before);
    }

    #[test]
    fn a_file_with_a_mistake_is_not_written_over() {
        let user = folder("broken").join("graphics.toml");
        std::fs::write(&user, "[apps\n").unwrap();
        assert!(save_in(std::slice::from_ref(&user), Change::Main(false)).is_err());
        assert_eq!(std::fs::read_to_string(&user).unwrap(), "[apps\n");
    }
}

//! Autark's package manager: signed packages from recipes, with install, remove, upgrade, search and rollback.

mod arch;
mod archbin;
mod archive;
mod build;
mod config;
mod db;
mod deps;
mod fetch;
mod ops;
mod repo;
mod trust;
mod version;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// The recipe reader is the library's, so Settings can read recipes without the rest; `crate::error` and `crate::recipe`
// name it for the modules below.
use autark_pkg::{error, recipe};
use config::Config;
use db::{Db, Installed, Item, Kind};
use error::{Context, Result, fail};
use recipe::Recipe;

const USAGE: &str = "usage: autark-pkg [options] <command> [names…]

  search <words>       recipes whose name or description has every word
  info <name>          a recipe and what's installed of it
  list                 installed packages
  files <name>         what an installed package owns
  owns <path>          which package owns a file
  install <names>      build (unless a build is cached) and install, dependencies first
  remove <names>       remove, refusing while other packages depend on them
  upgrade [names]      install the recipe's version of packages that differ from it (all by default); a recipe older
                       than what's installed is skipped, unless named, and then asked about (or --yes)
  rollback <name>      go back to the other kept build, and hold it there until installed again
  build <names>        build and sign staged recipes without installing
  import               take over the file lists the phase scripts recorded (/var/lib/autark/files)
  arch <names>         import recipes from Arch Linux (and the runtime dependencies they need), without installing
  refresh [names]      import the current Arch recipes again (all imported ones by default); upgrade then sees new versions
  keygen               make the signing key pair
  release-keygen <dir> make the offline release key pair (password-protected) in <dir>
  publish <dir> [names]  copy the newest builds to <dir>, signed with --key, with an index (all packages by default)
  verify <archive>     check an archive's signature
  clean                keep the newest builds of each package (`keep` in the settings, 2 by default, and the installed
                       one too) and drop older archives and build folders left by failed builds over a week ago

options:
  --root <dir>         act on a system in <dir> instead of /
  --config <file>      settings (default <root>/etc/autark/pkg.toml)
  --recipes <dir>      recipes folder, overriding the settings
  -n, --dry-run        say what would happen, change nothing
  --force              let a package take over files another one owns
  -y, --yes            import missing packages from Arch Linux, or go back to an older version, without asking
  --no-arch            never import: a package with no recipe is an error
  --no-repo            don't look for prebuilt packages in the `repo` setting
  --key <file>         the release secret key, for publish
  --password-file <f>  read the release key's password from a file instead of asking

With Autark's pacman installed, `install` offers Arch's signed binary of a command-line tool Autark has no recipe of
its own for, before building anything: it goes into a private Arch root (/var/lib/autark/arch), its commands get
wrappers in /usr/bin, and `install` and `upgrade` bring that whole root up to date.

A package with no recipe is imported from Arch Linux by `install` and `build` (asking first); the recipes it makes are
kept apart, in the `imported` setting, and the hand-written ones win a name both have.";

struct Options {
    dry_run: bool,
    force: bool,
    yes: bool,
    no_arch: bool,
    no_repo: bool,
    key: Option<PathBuf>,
    password_file: Option<PathBuf>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("autark-pkg: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut root, mut config_file, mut recipes_dir) = (PathBuf::from("/"), None, None);
    let mut options = Options {
        dry_run: false,
        force: false,
        yes: false,
        no_arch: false,
        no_repo: false,
        key: None,
        password_file: None,
    };
    let mut words = Vec::new();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| {
            args.next()
                .ok_or_else(|| error::Error(format!("{flag} needs a value")))
        };
        match arg.as_str() {
            "--root" => root = PathBuf::from(value("--root")?),
            "--config" => config_file = Some(PathBuf::from(value("--config")?)),
            "--recipes" => recipes_dir = Some(PathBuf::from(value("--recipes")?)),
            "-n" | "--dry-run" => options.dry_run = true,
            "--force" => options.force = true,
            "-y" | "--yes" => options.yes = true,
            "--no-arch" => options.no_arch = true,
            "--no-repo" => options.no_repo = true,
            "--key" => options.key = Some(PathBuf::from(value("--key")?)),
            "--password-file" => {
                options.password_file = Some(PathBuf::from(value("--password-file")?))
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            flag if flag.starts_with('-') => {
                return fail(format!("unknown option {flag}\n{USAGE}"));
            }
            _ => words.push(arg),
        }
    }
    let Some((command, names)) = words.split_first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let root = std::fs::canonicalize(&root).ctx(&root)?;
    let config = Config::load(&root, config_file.as_deref(), recipes_dir.as_deref())?;
    let changes = matches!(
        command.as_str(),
        "install"
            | "remove"
            | "upgrade"
            | "rollback"
            | "build"
            | "import"
            | "keygen"
            | "arch"
            | "refresh"
            | "clean"
    );
    if changes && !options.dry_run && config.is_live() && !build::is_root() {
        return fail(format!("{command} changes the system: run it as root"));
    }
    // Builds run in a transient scope so they cannot starve the desktop; this runs the same command again inside one.
    build::enter_scope(command, options.dry_run, config.is_live())?;
    if changes && !options.dry_run {
        archbin::sweep(&config);
    }
    let need = |what: &str| {
        if names.is_empty() {
            fail(format!("{command} needs {what}"))
        } else {
            Ok(())
        }
    };
    match command.as_str() {
        "search" => search(&config, names),
        "info" => {
            need("a name")?;
            names.iter().try_for_each(|name| info(&config, name))
        }
        "list" => list(&config),
        "files" => {
            need("a name")?;
            let db = Db::open_read(&config)?;
            for name in names {
                if db.get(name)?.is_none() {
                    return fail(format!("{name} isn't installed"));
                }
                for item in db.files(name)? {
                    println!(
                        "{}{}",
                        item.path,
                        if item.kind == Kind::Dir { "/" } else { "" }
                    );
                }
            }
            Ok(())
        }
        "owns" => {
            need("a path")?;
            let owners = Db::open_read(&config)?.owners()?;
            for path in names {
                match owners.get(path.as_str()) {
                    Some(owner) => println!("{path}: {owner}"),
                    None => println!("{path}: no package"),
                }
            }
            Ok(())
        }
        "install" => {
            need("names")?;
            install(&config, names, &options)
        }
        "remove" => {
            need("names")?;
            remove(&config, names, &options)
        }
        "upgrade" => upgrade(&config, names, &options),
        "rollback" => {
            need("a name")?;
            names
                .iter()
                .try_for_each(|name| rollback(&config, name, &options))
        }
        "build" => {
            need("names")?;
            let recipes = recipes_for(&config, names, &options)?;
            for name in names {
                let Some(recipe) = recipes.get(name) else {
                    return fail(format!("no recipe named {name}"));
                };
                if recipe.mode == recipe::Mode::Tracked {
                    return fail(format!(
                        "{name} is tracked: it installs as it builds, so use install"
                    ));
                }
                if !options.dry_run {
                    let sources = fetch::sources(&config, recipe)?;
                    let built = build::build(&config, recipe, &sources, &Default::default())?;
                    // The installed build's archive is never pruned, however many newer ones were built since.
                    match Db::open_read(&config) {
                        Ok(db) => {
                            let installed = ops::installed_archive(&config, &db, name);
                            prune(&config, name, installed.as_deref())?;
                        }
                        Err(why) => println!(
                            "   old builds not pruned: the package database can't be read: {why}"
                        ),
                    }
                    println!("   {}", built.archive.display());
                }
            }
            Ok(())
        }
        "import" => import(&config, &options),
        "arch" => {
            need("names")?;
            arch::import(&config, names)
        }
        "refresh" => {
            let mut wanted = names.to_vec();
            if wanted.is_empty() {
                wanted = arch::imported_names(&load_recipes(&config)?);
            }
            if wanted.is_empty() {
                println!("nothing imported yet");
                return Ok(());
            }
            arch::import(&config, &wanted)
        }
        "clean" => {
            if !names.is_empty() {
                return fail("clean takes no names");
            }
            let db = Db::open_for(&config, options.dry_run)?;
            let cleaned = ops::clean(&config, &db, std::time::SystemTime::now(), options.dry_run)?;
            let verb = if options.dry_run {
                "would remove"
            } else {
                "removed"
            };
            for path in cleaned.archives.iter().chain(&cleaned.trees) {
                println!("{verb} {}", path.display());
            }
            println!(
                "{verb} {} archives and {} build folders, {} KiB",
                cleaned.archives.len(),
                cleaned.trees.len(),
                cleaned.bytes / 1024
            );
            Ok(())
        }
        "keygen" => {
            let path = archive::keygen(&config)?;
            println!(
                "secret key: {} (root only)\npublic key: {}",
                config.secret_key.display(),
                path.display()
            );
            println!(
                "check an archive with: minisign -V -p {} -m <archive>",
                path.display()
            );
            Ok(())
        }
        "release-keygen" => {
            need("a folder")?;
            let password = repo::password(
                "Password for the release key",
                options.password_file.as_deref(),
            )?;
            if options.password_file.is_none() && repo::password("Again", None)? != password {
                return fail("the two passwords differ");
            }
            let (secret, public) = archive::release_keygen(Path::new(&names[0]), &password)?;
            println!(
                "secret key: {} (keep it offline, with its password)\npublic key: {} (put it in the keys folder of systems that should trust releases)",
                secret.display(),
                public.display()
            );
            Ok(())
        }
        "publish" => {
            need("a folder")?;
            let Some(key) = &options.key else {
                return fail("publish needs --key <the release secret key>");
            };
            let password =
                repo::password("Release key password", options.password_file.as_deref())?;
            let count = repo::publish(&config, Path::new(&names[0]), key, &password, &names[1..])?;
            println!(
                "published {count} package(s) to {}: upload the folder's files to the repository",
                names[0]
            );
            Ok(())
        }
        "verify" => {
            need("an archive")?;
            for path in names {
                let info = archive::verify(&config, Path::new(path))?;
                println!("{path}: good signature, {} {}", info.name, info.version);
            }
            Ok(())
        }
        other => fail(format!("unknown command {other}\n{USAGE}")),
    }
}

/// The hand-written recipes, and below them the ones imported from Arch Linux.
///
/// Root reads them only from a folder only root can change (see [`trust`]), and through its resolved path, so every
/// command that goes on to fetch, build or install what a recipe says has been through the check.
fn load_recipes(config: &Config) -> Result<BTreeMap<String, Recipe>> {
    let recipes = if build::is_root() {
        trust::require_root_owned(&config.recipes)?
    } else {
        config.recipes.clone()
    };
    let mut all = recipe::load_all(&recipes)?;
    if let Some(dir) = &config.imported {
        for (name, recipe) in recipe::load_imported(dir) {
            all.entry(name).or_insert(recipe);
        }
    }
    Ok(all)
}

/// The recipes with every wanted name present: a name nobody has a recipe for is imported from Arch Linux first
/// (after asking), unless --no-arch. A dry run only says that it would.
fn recipes_for(
    config: &Config,
    wanted: &[String],
    options: &Options,
) -> Result<BTreeMap<String, Recipe>> {
    let mut recipes = load_recipes(config)?;
    let missing: Vec<String> = wanted
        .iter()
        .filter(|name| !recipes.contains_key(*name))
        .cloned()
        .collect();
    if missing.is_empty() || options.no_arch || config.imported.is_none() {
        return Ok(recipes);
    }
    if options.dry_run {
        println!(
            "not in Autark's recipes: {} (would be imported from Arch Linux)",
            missing.join(", ")
        );
        return Ok(recipes);
    }
    arch::confirm(&missing, options.yes)?;
    arch::import(config, &missing)?;
    recipes = load_recipes(config)?;
    Ok(recipes)
}

fn search(config: &Config, words: &[String]) -> Result<()> {
    let recipes = load_recipes(config)?;
    let installed = Db::open_read(config)?.all()?;
    let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    for recipe in recipes.values() {
        let haystack = format!("{} {}", recipe.name, recipe.description).to_lowercase();
        if words.iter().all(|word| haystack.contains(word.as_str())) {
            let state = match installed.get(&recipe.name) {
                Some(info) if info.version == recipe.full_version() => "  [installed]".to_owned(),
                Some(info) => format!("  [installed {}]", info.version),
                None => String::new(),
            };
            let description = if recipe.description.is_empty() {
                String::new()
            } else {
                format!("\n    {}", recipe.description)
            };
            println!(
                "{} {}{state}{description}",
                recipe.name,
                recipe.full_version()
            );
        }
    }
    Ok(())
}

fn info(config: &Config, name: &str) -> Result<()> {
    let recipes = load_recipes(config)?;
    let db = Db::open_read(config)?;
    let installed = db.get(name)?;
    let recipe = recipes.get(name);
    if recipe.is_none() && installed.is_none() {
        return fail(format!("no recipe or installed package named {name}"));
    }
    println!("{name}");
    if let Some(recipe) = recipe {
        println!(
            "  recipe:      {} ({}{})",
            recipe.full_version(),
            recipe.mode.name(),
            if recipe.imported {
                ", imported from Arch Linux"
            } else {
                ""
            }
        );
        if !recipe.description.is_empty() {
            println!("  description: {}", recipe.description);
        }
        if !recipe.depends.is_empty() {
            println!("  depends:     {}", recipe.depends.join(" "));
        }
        for source in &recipe.sources {
            println!("  source:      {} ({})", source.url, source.checksum);
        }
    }
    match installed {
        Some(info) => {
            println!(
                "  installed:   {}{}, {} paths",
                info.version,
                if info.held {
                    " (held after a rollback)"
                } else {
                    ""
                },
                db.files(name)?.len()
            );
            let from = if info.is_arch() {
                "Arch Linux's signed binary, in the private Arch root"
            } else {
                info.archive
                    .as_deref()
                    .unwrap_or("the phase scripts (imported)")
            };
            println!("  from:        {from}");
        }
        None => println!("  installed:   no"),
    }
    let kept = cached(config, name)?;
    if !kept.is_empty() {
        println!(
            "  kept builds: {}",
            kept.iter()
                .map(|(version, _)| version.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

fn list(config: &Config) -> Result<()> {
    for (name, info) in Db::open_read(config)?.all()? {
        println!(
            "{name} {}{}",
            info.version,
            if info.held { " (held)" } else { "" }
        );
    }
    Ok(())
}

/// Arch's signed binary comes before a source build, for a name Autark has no recipe of its own for. Returns the
/// names left to build.
fn from_arch(config: &Config, names: &[String], options: &Options) -> Result<Vec<String>> {
    let recipes = load_recipes(config)?;
    // A system that never installed anything has no database to read.
    let db = if options.dry_run && !config.db.exists() {
        None
    } else {
        Some(Db::open_for(config, options.dry_run)?)
    };
    let installed = match &db {
        Some(db) => db.all()?,
        None => BTreeMap::new(),
    };
    let (mut rest, mut candidates) = (Vec::new(), Vec::new());
    for name in names {
        match installed.get(name) {
            Some(info) if info.is_arch() => println!(
                "{name} {} is already installed, as Arch's binary (`upgrade` brings it up to date)",
                info.version
            ),
            None if !options.no_arch && recipes.get(name).is_none_or(|recipe| recipe.imported) => {
                candidates.push(name.clone());
            }
            _ => rest.push(name.clone()),
        }
    }
    let Some(db) = db.filter(|_| !candidates.is_empty()) else {
        rest.extend(candidates);
        return Ok(rest);
    };
    if !archbin::available(config) {
        println!("for Arch's signed binaries instead of a source build: autark-pkg install pacman");
        rest.extend(candidates);
    } else if options.dry_run {
        println!(
            "would install Arch's signed binary, where Arch has one: {}",
            candidates.join(", ")
        );
    } else {
        rest.extend(archbin::install(config, &db, &candidates, options.yes)?);
    }
    Ok(rest)
}

fn install(config: &Config, names: &[String], options: &Options) -> Result<()> {
    let names = &from_arch(config, names, options)?;
    if names.is_empty() {
        return Ok(());
    }
    let recipes = recipes_for(config, names, options)?;
    if options.dry_run && names.iter().any(|name| !recipes.contains_key(name)) && !options.no_arch {
        return Ok(()); // recipes_for has said which would be imported; the rest of the plan needs them
    }
    let db = Db::open_for(config, options.dry_run)?;
    let installed = db.all()?;
    let present = built(&installed);
    let order = deps::install_order(names, &recipes, &present)?;
    let order: Vec<String> = order
        .into_iter()
        .filter(|name| {
            let same = installed.get(name).is_some_and(|info| {
                !info.is_arch() && info.version == recipes[name].full_version() && !info.held
            });
            if same {
                println!(
                    "{name} {} is already installed",
                    recipes[name].full_version()
                );
            }
            !same
        })
        .collect();
    if order.is_empty() {
        return Ok(());
    }
    println!(
        "to install: {}",
        order
            .iter()
            .map(|name| format!("{name} {}", recipes[name].full_version()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if options.dry_run {
        return Ok(());
    }
    for name in &order {
        put(config, &db, &recipes[name], options)?;
    }
    Ok(())
}

/// Installs the recipe's version: from the cache if that build is kept, otherwise built first.
fn put(config: &Config, db: &Db, recipe: &Recipe, options: &Options) -> Result<()> {
    if db.get(&recipe.name)?.is_some_and(|info| info.is_arch()) {
        return fail(format!(
            "{0} is installed as Arch's binary, which what is built here can't use: `autark-pkg remove {0}` first",
            recipe.name
        ));
    }
    let cached = config
        .cache
        .join(archive::file_name(&recipe.name, &recipe.full_version()));
    let from_repo = if cached.exists() || options.no_repo {
        None
    } else {
        repo::prebuilt(config, &recipe.name, &recipe.full_version())?
    };
    let (archive, extract) = if cached.exists() && archive::signature_path(&cached).exists() {
        println!(
            "== {} {}: from the kept build",
            recipe.name,
            recipe.full_version()
        );
        (cached, true)
    } else if let Some(downloaded) = from_repo {
        println!(
            "== {} {}: prebuilt, from the repository",
            recipe.name,
            recipe.full_version()
        );
        (downloaded, true)
    } else {
        let sources = fetch::sources(config, recipe)?;
        let built = build::build(config, recipe, &sources, &db.owners()?)?;
        (built.archive, !built.installed)
    };
    ops::install(
        config,
        db,
        &ops::Install {
            archive: &archive,
            extract,
            held: false,
            force: options.force,
        },
    )?;
    prune(config, &recipe.name, Some(&archive))
}

fn remove(config: &Config, names: &[String], options: &Options) -> Result<()> {
    let db = Db::open_for(config, options.dry_run)?;
    let installed = db.all()?;
    let depends: BTreeMap<String, Vec<String>> = installed
        .iter()
        .map(|(name, info)| (name.clone(), info.depends.clone()))
        .collect();
    for name in names {
        if !installed.contains_key(name) {
            return fail(format!("{name} isn't installed"));
        }
        let needed_by = deps::dependents(name, &depends, names);
        if !needed_by.is_empty() {
            return fail(format!("{name} is needed by {}", needed_by.join(", ")));
        }
    }
    println!("to remove: {}", names.join(", "));
    if options.dry_run {
        return Ok(());
    }
    let (arch, built): (Vec<String>, Vec<String>) = names
        .iter()
        .cloned()
        .partition(|name| installed[name].is_arch());
    // Arch's first: removing them takes Autark's pacman, which may be going too.
    if !arch.is_empty() {
        archbin::remove(config, &db, &arch)?;
    }
    built
        .iter()
        .try_for_each(|name| ops::remove(config, &db, name))
}

/// The installed packages a recipe can depend on: Arch's binaries are in their own root, out of its reach.
fn built(installed: &BTreeMap<String, Installed>) -> BTreeSet<String> {
    installed
        .values()
        .filter(|info| !info.is_arch())
        .map(|info| info.name.clone())
        .collect()
}

/// What `upgrade` would do: the packages to install the recipe's version of, and those it leaves alone.
#[derive(Debug, Default, PartialEq)]
struct UpgradePlan {
    due: Vec<String>,
    /// Named ones whose recipe is older: installed only after asking.
    back: Vec<String>,
    /// Not named, recipe older than what's installed: skipped.
    older: Vec<String>,
    held: Vec<String>,
}

fn plan_upgrade(
    recipes: &BTreeMap<String, Recipe>,
    candidates: &[&Installed],
    named: bool,
) -> UpgradePlan {
    let mut plan = UpgradePlan::default();
    for info in candidates {
        let Some(recipe) = recipes.get(&info.name) else {
            continue;
        };
        if info.version == recipe.full_version() {
            continue;
        }
        let name = info.name.clone();
        if info.held {
            plan.held.push(name);
        } else if version::compare(&recipe.full_version(), &info.version).is_lt() {
            if named {
                plan.back.push(name);
            } else {
                plan.older.push(name);
            }
        } else {
            plan.due.push(name);
        }
    }
    plan
}

/// What was built here goes to its recipe's version; then, if any of Arch's binaries is concerned, the whole private
/// Arch root is brought up to date.
fn upgrade(config: &Config, names: &[String], options: &Options) -> Result<()> {
    let db = Db::open_for(config, options.dry_run)?;
    let installed = db.all()?;
    let is_arch = |name: &String| installed.get(name).is_some_and(Installed::is_arch);
    let arch = if names.is_empty() {
        installed.values().any(Installed::is_arch)
    } else {
        names.iter().any(is_arch)
    };
    let built: Vec<String> = names.iter().filter(|name| !is_arch(name)).cloned().collect();
    if names.is_empty() || !built.is_empty() {
        upgrade_built(config, &db, &installed, &built, arch, options)?;
    }
    if !arch {
    } else if options.dry_run {
        println!("would upgrade the whole private Arch root");
    } else {
        archbin::upgrade(config, &db)?;
    }
    Ok(())
}

fn upgrade_built(
    config: &Config,
    db: &Db,
    installed: &BTreeMap<String, Installed>,
    names: &[String],
    arch: bool,
    options: &Options,
) -> Result<()> {
    let recipes = load_recipes(config)?;
    let candidates: Vec<&Installed> = if names.is_empty() {
        installed.values().filter(|info| !info.is_arch()).collect()
    } else {
        names
            .iter()
            .map(|name| {
                installed
                    .get(name)
                    .ok_or_else(|| error::Error(format!("{name} isn't installed")))
            })
            .collect::<Result<_>>()?
    };
    let plan = plan_upgrade(&recipes, &candidates, !names.is_empty());
    let change = |name: &String| {
        format!(
            "{name} {} → {}",
            installed[name].version,
            recipes[name].full_version()
        )
    };
    for name in &plan.held {
        println!(
            "{name} is held at {} after a rollback; `autark-pkg install {name}` takes the recipe's {}",
            installed[name].version,
            recipes[name].full_version()
        );
    }
    for name in &plan.older {
        println!(
            "skipped, the recipe is older than what's installed: {}; `autark-pkg upgrade {name}` goes back to it",
            change(name)
        );
    }
    if !plan.back.is_empty() {
        println!(
            "to go back to an older version: {}",
            plan.back.iter().map(change).collect::<Vec<_>>().join(", ")
        );
        if !options.dry_run {
            confirm_going_back(options.yes)?;
        }
    }
    let mut due = plan.due.clone();
    due.extend(plan.back.iter().cloned());
    if due.is_empty() {
        if !arch {
            println!("nothing to upgrade");
        }
        return Ok(());
    }
    let due = deps::sort(&due, &recipes)?;
    println!(
        "to upgrade: {}",
        due.iter()
            .map(|name| format!(
                "{name} {} → {}",
                installed[name].version,
                recipes[name].full_version()
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if options.dry_run {
        return Ok(());
    }
    // A new dependency an upgrade brings in is installed first.
    let present = built(installed);
    for name in deps::install_order(&due, &recipes, &present)? {
        put(config, db, &recipes[&name], options)?;
    }
    Ok(())
}

/// Going back a version is only done when the person running it says so, or passed --yes.
fn confirm_going_back(yes: bool) -> Result<()> {
    use std::io::{IsTerminal, Write};
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return fail("going back to an older version needs --yes");
    }
    print!("install the older version? [y/N] ");
    std::io::stdout().flush().ctx("stdout")?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).ctx("stdin")?;
    if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        fail("nothing changed")
    }
}

fn rollback(config: &Config, name: &str, options: &Options) -> Result<()> {
    let db = Db::open_for(config, options.dry_run)?;
    let Some(info) = db.get(name)? else {
        return fail(format!("{name} isn't installed"));
    };
    if info.is_arch() {
        return fail(format!(
            "{name} is Arch's binary: it is upgraded with the whole private Arch root, and there is no rollback"
        ));
    }
    let Some((version, archive)) = cached(config, name)?
        .into_iter()
        .find(|(version, _)| *version != info.version)
    else {
        return fail(format!(
            "no other build of {name} is kept (the cache keeps {})",
            config.keep
        ));
    };
    println!("to roll back: {name} {} → {version}", info.version);
    if options.dry_run {
        return Ok(());
    }
    ops::install(
        config,
        &db,
        &ops::Install {
            archive: &archive,
            extract: true,
            held: true,
            force: options.force,
        },
    )
}

/// The kept builds of a package, newest first.
fn cached(config: &Config, name: &str) -> Result<Vec<(String, PathBuf)>> {
    let Ok(entries) = std::fs::read_dir(&config.cache) else {
        return Ok(Vec::new());
    };
    let prefix = format!("{name}-");
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.ctx(&config.cache)?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(version) = file
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".tar.zst"))
        else {
            continue;
        };
        // "foo-bar-1.0-1" also starts with "foo-": a version starts with a digit and holds one dash.
        if !version.starts_with(|c: char| c.is_ascii_digit()) || version.matches('-').count() != 1 {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ctx(&config.cache)?;
        out.push((modified, version.to_owned(), entry.path()));
    }
    out.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    Ok(out
        .into_iter()
        .map(|(_, version, path)| (version, path))
        .collect())
}

/// Keeps the newest `keep` builds of a package, and always the one just installed.
fn prune(config: &Config, name: &str, keep_this: Option<&Path>) -> Result<()> {
    for (_, path) in cached(config, name)?.into_iter().skip(config.keep) {
        if Some(path.as_path()) == keep_this {
            continue;
        }
        std::fs::remove_file(&path).ctx(&path)?;
        let _ = std::fs::remove_file(archive::signature_path(&path));
    }
    Ok(())
}

/// Turns the phase scripts' file lists into installed packages: each list goes to the recipe that names it
/// (by name or in `imports`), at the recipe's version. Lists no recipe claims are steps, not packages.
fn import(config: &Config, options: &Options) -> Result<()> {
    let recipes = load_recipes(config)?;
    let dir = config.path("/var/lib/autark/files");
    let mut lists: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&dir).ctx(&dir)? {
        let entry = entry.ctx(&dir)?;
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ctx(&dir)?;
        lists.push((
            modified,
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
        ));
    }
    // Oldest first, so a rebuild's list (systemd-pam after systemd) wins a path both name.
    lists.sort();
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    let mut claimed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (_, list, path) in &lists {
        let Some(recipe) = recipes.values().find(|recipe| {
            recipe.name == list.to_lowercase() || recipe.imports.iter().any(|other| other == list)
        }) else {
            println!("skipped {list}: no recipe claims it");
            continue;
        };
        claimed
            .entry(recipe.name.clone())
            .or_default()
            .push(list.clone());
        for line in std::fs::read_to_string(path)
            .ctx(path)?
            .lines()
            .filter(|line| line.starts_with('/'))
        {
            owner.insert(line.to_owned(), recipe.name.clone());
        }
    }
    let db = Db::open(config)?;
    let mut by_package: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    for (path, name) in owner {
        let real = config.path(&path);
        let Ok(meta) = std::fs::symlink_metadata(&real) else {
            continue;
        };
        let kind = if meta.file_type().is_symlink() {
            Kind::Link
        } else if meta.is_file() {
            Kind::File(Some(fetch::sha256(&real)?))
        } else {
            continue;
        };
        by_package
            .entry(name)
            .or_default()
            .push(Item { path, kind });
    }
    for (name, items) in by_package {
        let recipe = &recipes[&name];
        if let Some(present) = db.get(&name)? {
            println!("skipped {name}: already installed ({})", present.version);
            continue;
        }
        println!(
            "{name} {}: {} paths from {}",
            recipe.full_version(),
            items.len(),
            claimed[&name].join(", ")
        );
        if options.dry_run {
            continue;
        }
        let info = Installed {
            name: name.clone(),
            version: recipe.full_version(),
            depends: recipe.depends.clone(),
            mode: recipe.mode.name().into(),
            installed: db::now(),
            archive: None,
            held: false,
        };
        db.save(&info, &items)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: &str, version: &str) -> (String, Recipe) {
        (
            name.to_owned(),
            Recipe {
                name: name.to_owned(),
                version: version.to_owned(),
                release: 1,
                description: String::new(),
                sources: vec![],
                depends: vec![],
                imports: vec![],
                mode: recipe::Mode::Staged,
                group: None,
                idle_cost: None,
                permissions: vec![],
                file: None,
                imported: false,
            },
        )
    }

    fn installed(name: &str, version: &str, held: bool) -> Installed {
        Installed {
            name: name.to_owned(),
            version: version.to_owned(),
            depends: vec![],
            mode: "staged".into(),
            installed: 0,
            archive: None,
            held,
        }
    }

    /// The recipes folder on an older commit must not take OpenSSL backwards on a plain `upgrade`.
    #[test]
    fn upgrade_skips_a_recipe_older_than_what_is_installed_unless_it_is_named() {
        let recipes: BTreeMap<String, Recipe> = [
            recipe("openssl", "3.4.1"),
            recipe("zlib", "1.3.2"),
            recipe("curl", "8.10.0"),
            recipe("xz", "5.6.0"),
        ]
        .into();
        let now = [
            installed("openssl", "3.5.0-1", false),
            installed("zlib", "1.3.1-1", false),
            installed("curl", "8.9.0-1", true),
            installed("xz", "5.6.0-1", false),
        ];
        let all: Vec<&Installed> = now.iter().collect();
        assert_eq!(
            plan_upgrade(&recipes, &all, false),
            UpgradePlan {
                due: vec!["zlib".into()],
                back: vec![],
                older: vec!["openssl".into()],
                held: vec!["curl".into()],
            }
        );
        assert_eq!(
            plan_upgrade(&recipes, &all[..1], true),
            UpgradePlan {
                back: vec!["openssl".into()],
                ..Default::default()
            }
        );
    }

    /// `build` prunes old builds and has to leave the installed one, however many newer ones came since.
    #[test]
    fn prune_leaves_the_path_it_is_told_is_installed_whatever_its_age() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = Config::load(&root, None, Some(&root)).unwrap();
        std::fs::create_dir_all(&config.cache).unwrap();
        let now = std::time::SystemTime::now();
        let made: Vec<PathBuf> = (0..4u64)
            .map(|n| {
                let path = config.cache.join(format!("zlib-1.{n}-1.tar.zst"));
                std::fs::write(&path, "x").unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(now - std::time::Duration::from_secs(10_000 - n * 1000))
                    .unwrap();
                path
            })
            .collect();
        prune(&config, "zlib", Some(&made[0])).unwrap();
        assert!(made[0].exists(), "the installed, oldest build stays");
        assert!(!made[1].exists(), "an unneeded old one goes");
        assert!(made[2].exists() && made[3].exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}

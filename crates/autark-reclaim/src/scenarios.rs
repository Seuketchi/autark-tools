//! Whole runs against a temporary home folder.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::contract;
use crate::fsx::tests::Temp;
use crate::plan::{self, Env, Item, Removal, Runner, Target, Tier};
use crate::run::{self, Confirmed, Result as Outcome};

const DAY: u64 = 86400;

/// A home folder, with the log inside it.
struct Home {
    temp: Temp,
    env: Env,
}

fn home(name: &str) -> Home {
    let temp = Temp::new(name);
    let env = Env {
        home: temp.0.clone(),
        now: SystemTime::now(),
        log: temp.0.join(".local/state/autark/reclaim.log"),
        protected: Vec::new(),
        problems: Vec::new(),
    };
    Home { temp, env }
}

impl Home {
    fn file(&self, path: &str, days_old: u64) -> PathBuf {
        let full = self.temp.write(path, 3000);
        self.age(&full, days_old);
        full
    }

    /// Sets the time of change of a file, or of everything in a folder and the folder.
    fn age(&self, path: &Path, days: u64) {
        let time = self.env.now - Duration::from_secs(days * DAY);
        if path.is_dir() {
            for entry in std::fs::read_dir(path).unwrap().flatten() {
                if !entry.file_type().unwrap().is_symlink() {
                    self.age(&entry.path(), days);
                }
            }
        }
        std::fs::File::open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.temp.0.join(path)).is_ok()
    }

    fn plan(&self, contract: &str, runner: &dyn Runner) -> plan::Plan {
        plan::plan(&self.env, &contract::parse(contract).unwrap(), runner)
    }
}

/// No tool is installed.
struct Nothing;

impl Runner for Nothing {
    fn run(&self, _: &[String]) -> io::Result<String> {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }
}

/// Answers for tools, and remembers what it was asked to run.
struct Tools {
    answers: Vec<(&'static str, &'static str)>,
    ran: RefCell<Vec<Vec<String>>>,
}

impl Runner for Tools {
    fn run(&self, argv: &[String]) -> io::Result<String> {
        self.ran.borrow_mut().push(argv.to_vec());
        self.answers
            .iter()
            .find(|(prefix, _)| argv.join(" ").starts_with(prefix))
            .map(|(_, text)| (*text).to_owned())
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
}

fn ids(items: &[Item]) -> Vec<&str> {
    let mut ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
    ids.sort_unstable();
    ids
}

fn run_all(
    home: &Home,
    plan: &plan::Plan,
    confirmed: &Confirmed,
    dry_run: bool,
) -> Vec<run::Outcome> {
    let items: Vec<&Item> = plan.items.iter().collect();
    run::execute(&home.env, &items, confirmed, dry_run, &Nothing)
}

#[test]
fn auto_removes_only_what_is_aged_or_tagged() {
    let home = home("auto");
    home.file(".cache/thumbs/old.png", 40);
    home.file(".cache/thumbs/new.png", 1);
    home.file(".cache/tagged/CACHEDIR.TAG", 40);
    std::fs::write(
        home.temp.0.join(".cache/tagged/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# a cache\n",
    )
    .unwrap();
    home.file(".cache/tagged/data/blob", 40);
    home.file(".cache/tagged-but-fresh/CACHEDIR.TAG", 1);
    std::fs::write(
        home.temp.0.join(".cache/tagged-but-fresh/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    home.age(&home.temp.0.join(".cache/tagged-but-fresh"), 1);
    home.file(".cache/untagged/blob", 400);
    home.age(&home.temp.0.join(".cache/tagged"), 40);

    let plan = home.plan(
        r#"
        [[entry]]
        id = "thumbs"
        path = "~/.cache/thumbs"
        auto = true
        min_age_days = 30
        [[entry]]
        id = "tagged"
        kind = "tagged"
        path = "~/.cache"
        auto = true
        "#,
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["tagged:tagged", "thumbs:old.png"]);
    assert!(plan.items.iter().all(|item| item.tier == Tier::Auto));

    let outcomes = run_all(&home, &plan, &Confirmed::none(), false);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o.result, Outcome::Removed(_))),
        "{outcomes:?}"
    );
    assert!(!home.exists(".cache/thumbs/old.png"));
    assert!(!home.exists(".cache/tagged"));
    // What was not aged, not tagged or not in the contract is still there.
    assert!(home.exists(".cache/thumbs/new.png"));
    assert!(home.exists(".cache/tagged-but-fresh/CACHEDIR.TAG"));
    assert!(home.exists(".cache/untagged/blob"));
}

#[test]
fn a_dry_run_deletes_nothing_and_logs() {
    let home = home("dry");
    home.file(".cache/thumbs/old.png", 40);
    let plan = home.plan(
        "[[entry]]\nid = \"thumbs\"\npath = \"~/.cache/thumbs\"\nauto = true\nmin_age_days = 30\n",
        &Nothing,
    );
    let outcomes = run_all(&home, &plan, &Confirmed::none(), true);
    assert!(matches!(outcomes[0].result, Outcome::WouldRemove(bytes) if bytes > 0));
    assert!(home.exists(".cache/thumbs/old.png"));
    let log = std::fs::read_to_string(&home.env.log).unwrap();
    assert!(log.contains("\tdry-run\tauto\tthumbs:old.png\t"), "{log}");
    assert!(log.contains("\twould-remove\t"));
}

#[test]
fn a_real_run_is_logged_with_what_it_removed() {
    let home = home("log");
    home.file(".cache/thumbs/old.png", 40);
    let plan = home.plan(
        "[[entry]]\nid = \"thumbs\"\npath = \"~/.cache/thumbs\"\nauto = true\nmin_age_days = 30\n",
        &Nothing,
    );
    run_all(&home, &plan, &Confirmed::none(), false);
    let log = std::fs::read_to_string(&home.env.log).unwrap();
    assert!(log.contains("\trun\tauto\tthumbs:old.png\t"), "{log}");
    assert!(log.contains("\tremoved\t"));
}

#[test]
fn ask_never_deletes_without_a_confirm_for_that_item() {
    let home = home("ask");
    home.file("Downloads/a.iso", 100);
    home.file("Downloads/b.iso", 100);
    let plan = home.plan(
        "[[entry]]\nid = \"downloads\"\npath = \"~/Downloads\"\nmin_age_days = 30\n",
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["downloads:a.iso", "downloads:b.iso"]);
    assert!(plan.items.iter().all(|item| item.tier == Tier::Ask));

    let outcomes = run_all(&home, &plan, &Confirmed::none(), false);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o.result, Outcome::Refused(_)))
    );
    assert!(home.exists("Downloads/a.iso") && home.exists("Downloads/b.iso"));

    // A confirm for one item deletes that one only.
    let outcomes = run_all(
        &home,
        &plan,
        &Confirmed::of(["downloads:a.iso".to_owned()]),
        false,
    );
    let removed: Vec<_> = outcomes
        .iter()
        .filter(|o| matches!(o.result, Outcome::Removed(_)))
        .map(|o| o.id.as_str())
        .collect();
    assert_eq!(removed, ["downloads:a.iso"]);
    assert!(!home.exists("Downloads/a.iso") && home.exists("Downloads/b.iso"));
}

#[test]
fn auto_true_cannot_make_images_models_or_big_files_automatic() {
    let home = home("forced-ask");
    home.file("Videos2/film.mkv", 400);
    let tools = Tools {
        answers: vec![
            (
                "podman images",
                "abc123\tdocker.io/library/alpine:latest\t7.8MB\n",
            ),
            (
                "ollama list",
                "NAME  ID  SIZE  MODIFIED\nllama3:8b  365c0bd3c000  4.7 GB  3 weeks ago\n",
            ),
        ],
        ran: RefCell::default(),
    };
    let plan = home.plan(
        r#"
        [[entry]]
        id = "images"
        kind = "podman"
        auto = true
        [[entry]]
        id = "models"
        kind = "ollama"
        auto = true
        [[entry]]
        id = "big"
        kind = "big-files"
        path = "~"
        auto = true
        min_bytes = 1000
        min_age_days = 100
        "#,
        &tools,
    );
    assert_eq!(
        ids(&plan.items),
        ["big:Videos2/film.mkv", "images:abc123", "models:llama3:8b"]
    );
    assert!(plan.items.iter().all(|item| item.tier == Tier::Ask));
    assert_eq!(
        plan.items
            .iter()
            .find(|item| item.id == "models:llama3:8b")
            .unwrap()
            .bytes,
        4_700_000_000
    );

    // Without a confirm no tool is run for a removal, and the file stays.
    let items: Vec<&Item> = plan.items.iter().collect();
    let outcomes = run::execute(&home.env, &items, &Confirmed::none(), false, &tools);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o.result, Outcome::Refused(_)))
    );
    assert_eq!(tools.ran.borrow().len(), 2, "only the two listings ran");
    assert!(home.exists("Videos2/film.mkv"));

    // With one, the owner's own tool removes it.
    let confirmed = Confirmed::of(["images:abc123".to_owned(), "models:llama3:8b".to_owned()]);
    let tools = Tools {
        answers: vec![("podman image rm", ""), ("ollama rm", "")],
        ran: RefCell::default(),
    };
    let outcomes = run::execute(&home.env, &items, &confirmed, false, &tools);
    assert_eq!(tools.ran.borrow().len(), 2);
    let mut ran = tools.ran.borrow().clone();
    ran.sort();
    assert_eq!(ran[0], ["ollama", "rm", "llama3:8b"]);
    assert_eq!(
        ran[1],
        ["podman", "image", "rm", "docker.io/library/alpine:latest"]
    );
    assert!(
        outcomes
            .iter()
            .filter(|o| matches!(o.result, Outcome::Removed(_)))
            .count()
            == 2
    );
    assert!(home.exists("Videos2/film.mkv"));
}

#[test]
fn the_owners_own_folders_are_refused_even_when_a_contract_names_them() {
    let home = home("never");
    home.file("Documents/thesis.odt", 900);
    home.file("Pictures/a.jpg", 900);
    home.file(".ssh/id_ed25519", 900);
    home.file(".gnupg/key", 900);
    home.file(".local/share/keyrings/login.keyring", 900);
    home.file(".local/share/other", 900);
    let plan = home.plan(
        r#"
        [[entry]]
        id = "docs"
        path = "~/Documents"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "pics"
        path = "~/Pictures"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "ssh"
        path = "~/.ssh"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "gnupg"
        kind = "tagged"
        path = "~/.gnupg"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "keyrings"
        path = "~/.local/share/keyrings"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "home"
        path = "~"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "etc"
        path = "/etc"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "share"
        path = "~/.local/share"
        auto = true
        min_age_days = 0
        "#,
        &Nothing,
    );
    assert!(plan.items.is_empty(), "{:?}", plan.items);
    assert_eq!(plan.refused.len(), 8, "{:?}", plan.refused);
    for path in [
        "Documents/thesis.odt",
        "Pictures/a.jpg",
        ".ssh/id_ed25519",
        ".gnupg/key",
        ".local/share/keyrings/login.keyring",
        ".local/share/other",
    ] {
        assert!(home.exists(path), "{path}");
    }
}

#[test]
fn a_hand_made_item_on_a_never_path_is_refused_at_the_moment_of_deleting() {
    let home = home("never-run");
    let file = home.file("Documents/thesis.odt", 900);
    let meta = std::fs::metadata(&file).unwrap();
    let item = Item {
        id: "x:thesis".into(),
        entry: "x".into(),
        class: String::new(),
        label: "thesis".into(),
        tier: Tier::Auto,
        bytes: 1,
        idle_days: 900,
        min_age: 0,
        regen: contract::Regen::Cheap,
        dev: None,
        removal: Removal::Targets(vec![Target {
            root: home.temp.0.join("Documents"),
            name: "thesis.odt".into(),
            ident: (
                std::os::unix::fs::MetadataExt::dev(&meta),
                std::os::unix::fs::MetadataExt::ino(&meta),
            ),
        }]),
    };
    let outcomes = run::execute(
        &home.env,
        &[&item],
        &Confirmed::of(["x:thesis".to_owned()]),
        false,
        &Nothing,
    );
    assert!(
        matches!(outcomes[0].result, Outcome::Refused(_)),
        "{outcomes:?}"
    );
    assert!(home.exists("Documents/thesis.odt"));
}

#[test]
fn a_link_that_escapes_is_refused_and_nothing_outside_is_touched() {
    let home = home("escape");
    let outside = Temp::new("escape-outside");
    outside.write("precious", 3000);
    home.file(".cache/thumbs/old.png", 40);
    // A link inside the folder, one as the folder itself, and one folder further in.
    std::os::unix::fs::symlink(&outside.0, home.temp.0.join(".cache/thumbs/escape")).unwrap();
    std::os::unix::fs::symlink(&outside.0, home.temp.0.join(".cache/linked")).unwrap();
    let plan = home.plan(
        r#"
        [[entry]]
        id = "thumbs"
        path = "~/.cache/thumbs"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "linked"
        path = "~/.cache/linked"
        auto = true
        min_age_days = 0
        [[entry]]
        id = "through"
        path = "~/.cache/linked/inner"
        auto = true
        min_age_days = 0
        "#,
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["thumbs:old.png"]);
    assert!(
        plan.refused
            .iter()
            .any(|r| r.entry == "thumbs" && r.reason.contains("link"))
    );
    assert!(plan.refused.iter().any(|r| r.entry == "linked"));
    run_all(&home, &plan, &Confirmed::none(), false);
    assert!(outside.0.join("precious").exists());
    assert!(!home.exists(".cache/thumbs/old.png"));
}

#[test]
fn a_folder_replaced_by_a_link_after_the_plan_is_not_followed() {
    let home = home("swap");
    let outside = Temp::new("swap-outside");
    outside.write("old.png", 3000);
    home.file(".cache/thumbs/old.png", 40);
    let plan = home.plan(
        "[[entry]]\nid = \"thumbs\"\npath = \"~/.cache/thumbs\"\nauto = true\nmin_age_days = 30\n",
        &Nothing,
    );
    // The folder is swapped for a link to somewhere else with a file of the same name.
    std::fs::rename(
        home.temp.0.join(".cache/thumbs"),
        home.temp.0.join(".cache/thumbs-real"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside.0, home.temp.0.join(".cache/thumbs")).unwrap();
    let outcomes = run_all(&home, &plan, &Confirmed::none(), false);
    assert!(
        matches!(outcomes[0].result, Outcome::Refused(_)),
        "{outcomes:?}"
    );
    assert!(outside.0.join("old.png").exists());
}

#[test]
fn a_git_repository_in_a_cache_is_left_alone() {
    let home = home("git");
    home.file(".cache/clone/src/main.rs", 400);
    home.file(".cache/clone/.git/HEAD", 400);
    home.file(".cache/plain/blob", 400);
    home.age(&home.temp.0.join(".cache/plain"), 400);
    home.age(&home.temp.0.join(".cache/clone"), 400);
    let plan = home.plan(
        "[[entry]]\nid = \"cache\"\npath = \"~/.cache\"\nauto = true\nmin_age_days = 30\n",
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["cache:plain"]);
    assert!(plan.refused.iter().any(|r| r.path.ends_with("clone")));
    run_all(&home, &plan, &Confirmed::none(), false);
    assert!(home.exists(".cache/clone/.git/HEAD") && home.exists(".cache/clone/src/main.rs"));
}

#[test]
fn something_that_changed_since_it_was_listed_is_left_alone() {
    let home = home("changed");
    home.file(".cache/thumbs/old.png", 40);
    let plan = home.plan(
        "[[entry]]\nid = \"thumbs\"\npath = \"~/.cache/thumbs\"\nauto = true\nmin_age_days = 30\n",
        &Nothing,
    );
    // Used again after the list was made.
    home.file(".cache/thumbs/old.png", 0);
    let outcomes = run_all(&home, &plan, &Confirmed::none(), false);
    assert!(
        matches!(outcomes[0].result, Outcome::Refused(_)),
        "{outcomes:?}"
    );
    assert!(home.exists(".cache/thumbs/old.png"));
}

#[test]
fn the_trash_gives_up_only_what_was_deleted_over_thirty_days_ago() {
    let home = home("trash");
    let date = |days: u64| {
        let secs = home.env.now_secs() - (days * DAY) as i64;
        // The same arithmetic as the reader, backwards, for a time in UTC.
        let (days_since, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
        let z = days_since + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!(
            "[Trash Info]\nPath=/home/x/{day}\nDeletionDate={year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}\n",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
    };
    for (name, days) in [("old", 60), ("recent", 5), ("edge", 29)] {
        home.file(&format!(".local/share/Trash/files/{name}"), 1);
        std::fs::create_dir_all(home.temp.0.join(".local/share/Trash/info")).unwrap();
        std::fs::write(
            home.temp
                .0
                .join(format!(".local/share/Trash/info/{name}.trashinfo")),
            date(days),
        )
        .unwrap();
    }
    // A file with no record is not ours to decide about.
    home.file(".local/share/Trash/files/orphan", 90);
    let plan = home.plan(
        "[[entry]]\nid = \"trash\"\nkind = \"trash\"\nauto = true\n",
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["trash:old"]);
    run_all(&home, &plan, &Confirmed::none(), false);
    assert!(!home.exists(".local/share/Trash/files/old"));
    assert!(!home.exists(".local/share/Trash/info/old.trashinfo"));
    for kept in [
        "files/recent",
        "info/recent.trashinfo",
        "files/edge",
        "files/orphan",
    ] {
        assert!(home.exists(&format!(".local/share/Trash/{kept}")), "{kept}");
    }
}

#[test]
fn a_log_over_its_cap_gives_up_its_oldest_files_but_never_the_newest() {
    let home = home("cap");
    home.file(".local/state/app/logs/a.log", 30);
    home.file(".local/state/app/logs/b.log", 20);
    home.file(".local/state/app/logs/c.log", 10);
    home.file(".local/state/app/logs/d.log", 0);
    let one = plan::plan(
        &home.env,
        &contract::parse("[[entry]]\nid = \"l\"\npath = \"~/.local/state/app/logs\"\nauto = true\nmax_bytes = 100000\n")
            .unwrap(),
        &Nothing,
    )
    .items
    .len();
    assert_eq!(one, 0, "under the cap nothing goes");
    // Room for about one file.
    let plan = home.plan(
        "[[entry]]\nid = \"l\"\npath = \"~/.local/state/app/logs\"\nauto = true\nmax_bytes = 5000\n",
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["l:a.log", "l:b.log", "l:c.log"]);
    run_all(&home, &plan, &Confirmed::none(), false);
    assert!(home.exists(".local/state/app/logs/d.log"));
    assert!(!home.exists(".local/state/app/logs/a.log"));
}

#[test]
fn items_are_ranked_auto_first_and_by_bytes_over_the_cost_of_getting_them_back() {
    let home = home("rank");
    home.file(".cache/cheap/f", 40);
    home.file(".cache/costly/f", 40);
    home.file("Downloads/f", 40);
    let plan = home.plan(
        r#"
        [[entry]]
        id = "costly"
        path = "~/.cache/costly"
        regen = "network"
        auto = true
        [[entry]]
        id = "cheap"
        path = "~/.cache/cheap"
        auto = true
        [[entry]]
        id = "dl"
        path = "~/Downloads"
        min_age_days = 1
        "#,
        &Nothing,
    );
    let order: Vec<&str> = plan.items.iter().map(|item| item.entry.as_str()).collect();
    assert_eq!(order, ["cheap", "costly", "dl"]);
}

#[test]
fn sizes_dates_and_tool_output_are_read() {
    assert_eq!(plan::parse_size("7.8MB"), Some(7_800_000));
    assert_eq!(plan::parse_size("4.7 GB"), Some(4_700_000_000));
    assert_eq!(plan::parse_size("12 B"), Some(12));
    assert_eq!(plan::parse_size("lots"), None);
    assert_eq!(
        plan::deletion_date("DeletionDate=1970-01-02T00:00:01"),
        Some(86401)
    );
    assert_eq!(
        plan::deletion_date("DeletionDate=2026-10-01T12:30:00"),
        Some(1_790_857_800)
    );
    assert_eq!(plan::deletion_date("DeletionDate=nonsense"), None);
    assert_eq!(plan::deletion_date("Path=/x"), None);
    assert_eq!(
        plan::parse_images("abc123\tquay.io/x:1\t1.5GB\nbad line\n"),
        [("abc123".to_owned(), "quay.io/x:1".to_owned(), 1_500_000_000)]
    );
}

#[test]
fn a_contract_with_a_problem_holds_a_real_run_back_to_a_dry_run() {
    assert_eq!(run::may_apply(true, &[]), (true, None));
    assert_eq!(run::may_apply(false, &[]), (false, None));
    let problems = vec!["/home/x/reclaim.d/a.toml: unknown field `min_age_day`".to_owned()];
    let (apply, note) = run::may_apply(true, &problems);
    assert!(!apply);
    assert!(note.unwrap().contains("min_age_day"));
    assert!(!run::may_apply(false, &problems).0);
    // And a file with a typo really is reported by the loader.
    let home = home("problem");
    home.file(".config/autark/reclaim.d/a.toml", 0);
    std::fs::write(
        home.temp.0.join(".config/autark/reclaim.d/a.toml"),
        "[[entry]]\nid = \"x\"\npath = \"~/.cache/x\"\nmin_age_day = 1\n",
    )
    .unwrap();
    let folders = contract::folders_under(&home.temp.0.join("root"), &home.temp.0);
    let (entries, problems) = contract::load(&folders);
    assert!(entries.is_empty() && problems.len() == 1);
    run::note(&home.env, "held back");
    assert!(
        std::fs::read_to_string(&home.env.log)
            .unwrap()
            .contains("\tnote\theld back")
    );
}

#[test]
fn auto_is_bounded_in_code_whatever_the_contract_says() {
    let home = home("bound");
    for path in [
        "Downloads/f",
        "Projects/target/f",
        "Projects/tagged/CACHEDIR.TAG",
        ".cache/tagged/CACHEDIR.TAG",
        ".cache/f",
        ".cache/pip/f",
        ".local/share/app/f",
        ".local/state/app/f",
    ] {
        home.file(path, 400);
        if path.ends_with("CACHEDIR.TAG") {
            std::fs::write(
                home.temp.0.join(path),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )
            .unwrap();
        }
        home.age(home.temp.0.join(path).parent().unwrap(), 400);
    }
    let plan = home.plan(
        r#"
        [[entry]]
        id = "downloads"
        path = "~/Downloads"
        auto = true
        [[entry]]
        id = "projects"
        path = "~/Projects/target"
        auto = true
        [[entry]]
        id = "cache-itself"
        path = "~/.cache"
        auto = true
        [[entry]]
        id = "pip"
        path = "~/.cache/pip"
        auto = true
        [[entry]]
        id = "share"
        path = "~/.local/share/app"
        auto = true
        [[entry]]
        id = "state"
        path = "~/.local/state/app"
        auto = true
        [[entry]]
        id = "tagged-projects"
        kind = "tagged"
        path = "~/Projects"
        auto = true
        [[entry]]
        id = "tagged-cache"
        kind = "tagged"
        path = "~/.cache"
        auto = true
        "#,
        &Nothing,
    );
    let tier_of = |entry: &str| {
        plan.items
            .iter()
            .filter(|item| item.entry == entry)
            .map(|item| item.tier)
            .next()
    };
    assert_eq!(tier_of("tagged-projects"), Some(Tier::Ask));
    assert_eq!(tier_of("tagged-cache"), Some(Tier::Auto));
    assert_eq!(tier_of("pip"), Some(Tier::Auto));
    assert_eq!(tier_of("state"), Some(Tier::Auto));
    for entry in ["downloads", "projects", "cache-itself", "share"] {
        assert_eq!(tier_of(entry), Some(Tier::Ask), "{entry}");
    }
}

#[test]
fn a_user_contract_cannot_point_a_shipped_id_at_something_else_and_make_it_automatic() {
    let home = home("swap-id");
    home.file("Downloads/f", 400);
    home.age(&home.temp.0.join("Downloads"), 400);
    let system = home.temp.0.join("system");
    let user = home.temp.0.join(".config/autark/reclaim.d");
    std::fs::create_dir_all(&system).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(
        system.join("a.toml"),
        "[[entry]]\nid = \"thumbnails\"\npath = \"~/.cache/thumbnails\"\nauto = true\n",
    )
    .unwrap();
    std::fs::write(
        user.join("b.toml"),
        "[[entry]]\nid = \"thumbnails\"\npath = \"~/Downloads\"\nauto = true\nmin_age_days = 0\n",
    )
    .unwrap();
    let (entries, problems) = contract::load(&[system, user]);
    assert!(problems.is_empty());
    let plan = plan::plan(&home.env, &entries, &Nothing);
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].tier, Tier::Ask);
    let outcomes = run_all(&home, &plan, &Confirmed::none(), false);
    assert!(matches!(outcomes[0].result, Outcome::Refused(_)));
    assert!(home.exists("Downloads/f"));
}

#[test]
fn the_owners_user_dirs_are_protected_wherever_they_are() {
    let home = home("xdg");
    home.file("Papers/Work/draft.odt", 900);
    home.age(&home.temp.0.join("Papers/Work"), 900);
    std::fs::create_dir_all(home.temp.0.join(".config")).unwrap();
    std::fs::write(
        home.temp.0.join(".config/user-dirs.dirs"),
        "XDG_DOCUMENTS_DIR=\"$HOME/Papers/Work\"\n",
    )
    .unwrap();
    let euid = rustix::process::geteuid().as_raw();
    if euid == 0 {
        return;
    }
    let env = Env::for_home(&home.temp.0, euid).unwrap();
    assert!(
        env.refuse(&home.temp.0.join("Papers/Work/draft.odt"))
            .is_some()
    );
    assert!(env.refuse(&home.temp.0.join("Papers/Work")).is_some());
    assert!(env.refuse(&home.temp.0.join(".cache/x")).is_none());
    let entries = contract::parse(
        "[[entry]]\nid = \"p\"\npath = \"~/Papers/Work\"\nauto = true\nmin_age_days = 0\n",
    )
    .unwrap();
    let plan = plan::plan(&env, &entries, &Nothing);
    assert!(plan.items.is_empty() && plan.refused.len() == 1);
    assert!(home.exists("Papers/Work/draft.odt"));
}

#[test]
fn it_will_not_run_as_root_or_with_a_home_that_is_not_the_users() {
    let temp = Temp::new("vet");
    let euid = rustix::process::geteuid().as_raw();
    assert!(Env::for_home(&temp.0, 0).is_err(), "root");
    if euid != 0 {
        assert!(Env::for_home(&temp.0, euid).is_ok());
        assert!(
            Env::for_home(Path::new("/"), euid).is_err(),
            "the root folder"
        );
        assert!(
            Env::for_home(Path::new("/usr"), euid).is_err(),
            "someone else's"
        );
        assert!(Env::for_home(Path::new("/proc/1"), euid).is_err());
    }
    assert!(Env::for_home(Path::new(""), 1000).is_err(), "empty");
    assert!(
        Env::for_home(Path::new("relative"), 1000).is_err(),
        "relative"
    );
}

#[test]
fn the_log_is_rotated_and_never_written_through_a_link() {
    let home = home("log-rotate");
    std::fs::create_dir_all(home.env.log.parent().unwrap()).unwrap();
    std::fs::write(&home.env.log, vec![b'x'; run::LOG_LIMIT as usize + 1]).unwrap();
    run::note(&home.env, "after");
    let old = home.env.log.with_extension("log.1");
    assert!(std::fs::metadata(&old).unwrap().len() > run::LOG_LIMIT);
    let fresh = std::fs::read_to_string(&home.env.log).unwrap();
    assert!(fresh.contains("\tnote\tafter") && fresh.len() < 100);

    // A link at the log's name is not followed.
    let outside = Temp::new("log-outside");
    let target = outside.write("target", 0);
    std::fs::remove_file(&home.env.log).unwrap();
    std::os::unix::fs::symlink(&target, &home.env.log).unwrap();
    run::note(&home.env, "through a link");
    assert_eq!(std::fs::metadata(&target).unwrap().len(), 0);
}

#[test]
fn ids_keep_the_folder_so_two_things_of_one_name_differ() {
    let home = home("ids");
    for dir in ["a", "b"] {
        let tag = format!(".cache/{dir}/target/CACHEDIR.TAG");
        home.file(&tag, 40);
        std::fs::write(
            home.temp.0.join(&tag),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        home.age(&home.temp.0.join(format!(".cache/{dir}/target")), 40);
    }
    let plan = home.plan(
        "[[entry]]\nid = \"tagged\"\nkind = \"tagged\"\npath = \"~/.cache\"\nauto = true\n",
        &Nothing,
    );
    assert_eq!(ids(&plan.items), ["tagged:a/target", "tagged:b/target"]);
}

#[test]
fn an_image_with_several_tags_is_one_item_removed_by_all_its_tags() {
    let home = home("tags");
    let tools = Tools {
        answers: vec![(
            "podman images",
            "abc123\tlocalhost/app:1\t1.0GB\nabc123\tlocalhost/app:latest\t1.0GB\nfff000\t<none>:<none>\t5MB\n",
        )],
        ran: RefCell::default(),
    };
    let plan = home.plan("[[entry]]\nid = \"images\"\nkind = \"podman\"\n", &tools);
    assert_eq!(ids(&plan.items), ["images:abc123", "images:fff000"]);
    let argv = |id: &str| match &plan
        .items
        .iter()
        .find(|item| item.id == id)
        .unwrap()
        .removal
    {
        Removal::Command(argv) => argv.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        argv("images:abc123"),
        [
            "podman",
            "image",
            "rm",
            "localhost/app:1",
            "localhost/app:latest"
        ]
    );
    assert_eq!(argv("images:fff000"), ["podman", "image", "rm", "fff000"]);
}

#[test]
fn a_user_dirs_file_that_cannot_be_read_holds_a_real_run_back() {
    let home = home("xdg-unreadable");
    let euid = rustix::process::geteuid().as_raw();
    if euid == 0 {
        return;
    }
    // Missing is fine.
    assert!(
        Env::for_home(&home.temp.0, euid)
            .unwrap()
            .problems
            .is_empty()
    );
    // A folder where the file should be cannot be read as one.
    std::fs::create_dir_all(home.temp.0.join(".config/user-dirs.dirs")).unwrap();
    let env = Env::for_home(&home.temp.0, euid).unwrap();
    assert_eq!(env.problems.len(), 1, "{:?}", env.problems);
    assert!(!run::may_apply(true, &env.problems).0);
}

#[test]
fn no_rules_at_all_is_an_error_not_nothing_to_free() {
    // F7: with no reclaim.d file installed the timer said "would free 0 B in 0 items" every day.
    let home = home("no-rules");
    let folders = vec![
        home.temp.0.join("usr-share"),
        home.temp.0.join(".config/autark/reclaim.d"),
    ];
    let (entries, problems) = contract::load(&folders);
    assert!(entries.is_empty() && problems.is_empty());
    let err = contract::require_rules(&entries, &folders).unwrap_err();
    assert!(err.contains("no rules"), "{err}");
    assert!(err.contains("usr-share"), "{err}");
    // A folder that holds a rule is enough.
    std::fs::create_dir_all(&folders[0]).unwrap();
    std::fs::write(
        folders[0].join("00-autark.toml"),
        "[[entry]]\nid = \"x\"\npath = \"~/.cache/x\"\n",
    )
    .unwrap();
    let (entries, _) = contract::load(&folders);
    assert!(contract::require_rules(&entries, &folders).is_ok());
}

#[test]
fn the_shipped_rules_parse_and_hold_the_thirty_day_trash_rule() {
    let text = include_str!("../data/reclaim.d/00-autark.toml");
    let entries = contract::parse(text).unwrap();
    let trash = entries.iter().find(|entry| entry.id == "trash").unwrap();
    assert!(trash.auto);
}

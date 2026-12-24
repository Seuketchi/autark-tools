//! `autark-reclaim`: frees disk space by contract (`reclaim.d/*.toml`).
//!
//! ```text
//! autark-reclaim [--auto] [--apply]   the AUTO tier; a dry run that only logs, unless --apply
//! autark-reclaim --list               everything that could go, AUTO and ASK; changes nothing
//! autark-reclaim --pick [MOUNT]       the picker window (what the "Free up space" notice opens)
//! ```
//!
//! It runs as the user, never as root, and only inside the home folder. See the library for what it refuses.

#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
mod picker;

use autark_reclaim::plan::{System, Tier};
use autark_reclaim::run::{self, Confirmed};

const USAGE: &str = "usage: autark-reclaim [--auto] [--apply] | --list | --pick [MOUNT]";

fn main() -> gtk::glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    if flag("--help") || flag("-h") {
        println!("{USAGE}");
        return gtk::glib::ExitCode::SUCCESS;
    }
    if let Some(at) = args.iter().position(|arg| arg == "--pick") {
        return picker::run(args.get(at + 1).cloned());
    }
    let known = ["--auto", "--apply", "--list"];
    if let Some(bad) = args.iter().find(|arg| !known.contains(&arg.as_str())) {
        eprintln!("autark-reclaim: {bad}\n{USAGE}");
        return gtk::glib::ExitCode::FAILURE;
    }
    match cli(flag("--list"), flag("--apply")) {
        Ok(()) => gtk::glib::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("autark-reclaim: {err}");
            gtk::glib::ExitCode::FAILURE
        }
    }
}

fn cli(list: bool, apply: bool) -> Result<(), String> {
    let (env, items, problems) = picker::scan(None)?;
    for problem in &problems {
        eprintln!("autark-reclaim: {problem}");
    }
    if list {
        for item in &items {
            println!(
                "{}\t{}\t{}\t{}",
                item.tier.name(),
                picker::human(item.bytes),
                item.id,
                item.label
            );
        }
        return Ok(());
    }
    // With a problem in the contract nothing is deleted: a file left out may have been the one that limited something.
    let (apply, held) = run::may_apply(apply, &problems);
    if let Some(text) = held {
        eprintln!("autark-reclaim: {text}");
        run::note(&env, &text);
    }
    // The timer's job: only AUTO, and nothing is asked.
    let auto: Vec<_> = items
        .iter()
        .filter(|item| item.tier == Tier::Auto)
        .collect();
    let outcomes = run::execute(&env, &auto, &Confirmed::none(), !apply, &System);
    let bytes: u64 = outcomes.iter().map(|outcome| outcome.bytes()).sum();
    let verb = if apply { "freed" } else { "would free" };
    println!(
        "autark-reclaim: {verb} {} in {} items",
        picker::human(bytes),
        outcomes.len()
    );
    Ok(())
}

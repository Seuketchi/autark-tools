//! Budget: electricity first, with the rest of your money to follow. With no arguments it opens the window;
//! `autark-budget electric …` does the same from the terminal (see `cli`).

mod backup;
mod bars;
mod calendar_pane;
mod cli;
mod electric_pane;
mod mascot;
mod paychecks_pane;
mod plan_pane;
mod remind;
mod settings;
mod spending_pane;
mod text;
mod ui;
mod view;
mod window;

use gtk::glib;
use gtk::prelude::*;

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return open_window();
    }
    if matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", cli::USAGE);
        return glib::ExitCode::SUCCESS;
    }
    let store = autark_finance::store::Store::open(autark_finance::store::Store::default_dir());
    let mut settings = settings::Settings::load();
    let today = chrono::Local::now().date_naive();
    match args[0].as_str() {
        "backup" | "restore" => return finish(backup_or_restore(&args, &store, today)),
        "remind" => return finish(remind(&args[1..], &store, &settings, today)),
        _ => {}
    }
    match cli::run(&args, &store, &mut settings, today) {
        Ok(outcome) => {
            println!("{}", outcome.text);
            if outcome.settings_changed
                && let Err(error) = settings.save()
            {
                eprintln!("could not save your settings: {error}");
                return glib::ExitCode::FAILURE;
            }
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            glib::ExitCode::from(2)
        }
    }
}

fn finish(result: Result<String, String>) -> glib::ExitCode {
    match result {
        Ok(text) => {
            println!("{text}");
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            glib::ExitCode::from(2)
        }
    }
}

/// The settings file these commands copy: your own `budget.toml`.
fn settings_path() -> Result<std::path::PathBuf, String> {
    autark_common::config::paths("budget")
        .into_iter()
        .next()
        .ok_or_else(|| "no config folder".to_string())
}

fn backup_or_restore(
    args: &[String],
    store: &autark_finance::store::Store,
    today: chrono::NaiveDate,
) -> Result<String, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    backup::command(&args, store.dir(), &settings_path()?, today)
}

/// `remind`: say the payday and bills-due reminder, if there is one. `--always` says the payday summary on any day.
fn remind(
    args: &[String],
    store: &autark_finance::store::Store,
    settings: &settings::Settings,
    today: chrono::NaiveDate,
) -> Result<String, String> {
    let always = args.iter().any(|a| a == "--always");
    if let Some(unknown) = args.iter().find(|a| *a != "--always") {
        return Err(format!("remind takes only --always, not “{unknown}”"));
    }
    let Some(period) = view::current(store, settings, today) else {
        return Ok("No paydays are set, so nothing to remind.".into());
    };
    match remind::reminder(&period, today, always) {
        Some(reminder) => {
            remind::send(&reminder)?;
            Ok(format!("{}\n{}", reminder.title, reminder.body))
        }
        None => Ok("Nothing to remind today.".into()),
    }
}

fn open_window() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Budget")
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("budget.css")));
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let store = autark_finance::store::Store::open(autark_finance::store::Store::default_dir());
        window::Budget::new(app, store, settings::Settings::load())
            .window
            .present();
    });
    // The arguments are ours, not GTK's.
    app.run_with_args::<&str>(&[])
}

#[cfg(test)]
mod tests {
    /// The selectors of every rule in `css`, comments dropped.
    fn selectors(css: &str) -> Vec<String> {
        let mut plain = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            plain.push_str(&rest[..start]);
            rest = rest[start..]
                .split_once("*/")
                .map_or("", |(_, after)| after);
        }
        plain.push_str(rest);
        plain
            .split('}')
            .filter_map(|rule| rule.split_once('{'))
            .flat_map(|(head, _)| head.split(',').map(|s| s.trim().to_owned()))
            .filter(|selector| !selector.is_empty())
            .collect()
    }

    #[test]
    fn linen_rules_are_on_the_linen_window_and_frost_rules_on_the_frost_one() {
        let css = include_str!("budget.css");
        let at = css.find("/* Frost:").expect("a Frost section");
        let (linen, frost) = css.split_at(at);
        let linen = selectors(linen);
        assert!(linen.len() > 50);
        for selector in linen {
            let window = selector.split([' ', ':']).next().unwrap_or_default();
            assert_eq!(window, "window.budget", "{selector}");
        }
        let frost = selectors(frost);
        assert!(frost.len() > 40);
        for selector in frost {
            assert!(selector.starts_with("window.budget-frost"), "{selector}");
        }
    }

    /// The declarations of the rule whose selector list holds `selector`, comments dropped.
    fn rule<'a>(css: &'a str, selector: &str) -> Option<&'a str> {
        css.split('}').find_map(|rule| {
            let (head, body) = rule.split_once('{')?;
            let head = head.rsplit("*/").next().unwrap_or(head);
            head.split(',')
                .any(|s| s.trim() == selector)
                .then_some(body)
        })
    }

    #[test]
    fn in_frost_a_ticked_box_is_the_accent() {
        let css = include_str!("budget.css");
        let ticked =
            rule(css, "window.budget-frost check:checked").expect("a rule for a ticked box");
        assert!(ticked.contains("background-color: @accent;"), "{ticked}");
        let plain = rule(css, "window.budget-frost check").expect("a rule for a box");
        assert!(plain.contains("background-image: none;"), "{plain}");
    }
}

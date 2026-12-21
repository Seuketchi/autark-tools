//! Notes: Apple Notes on the surface, Obsidian underneath. Every note is a Markdown file in a
//! folder you choose (the vault), linked with `[[note name]]`.
//!
//! `autark-notes [folder]` opens that folder; otherwise `vault` from notes.toml, the last vault
//! opened, or `~/Notes`. `autark-notes <file>` opens one plain-text file on its own, with no vault.

mod config;
mod editor;
mod file;
mod graph;
mod markdown;
mod state;
mod switcher;
mod vault;
mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

fn main() -> glib::ExitCode {
    let arg = std::env::args().nth(1).map(PathBuf::from);
    let app = gtk::Application::builder()
        .application_id("org.autark.Notes")
        .build();
    app.connect_startup(|_| load_css());
    let notes: RefCell<Option<Rc<window::Notes>>> = RefCell::default();
    app.connect_activate(move |app| {
        if let Some(notes) = &*notes.borrow() {
            notes.window.present();
            return;
        }
        if let Some(path) = arg.as_ref().filter(|path| path.is_file()) {
            match file::open(app, path) {
                Some(window) => window.present(),
                None => app.quit(),
            }
            return;
        }
        let root = vault_root(arg.clone());
        if let Err(err) = std::fs::create_dir_all(&root) {
            eprintln!("notes: {}: {err}", root.display());
        }
        config::remember_vault(&root);
        let window = window::Notes::new(app, &root);
        window.window.present();
        notes.replace(Some(window));
    });
    // GTK would read our folder argument as a file to open.
    app.run_with_args(&[] as &[&str])
}

fn vault_root(arg: Option<PathBuf>) -> PathBuf {
    let config: config::Notes = autark_common::config::load("notes");
    let root = arg
        .or_else(|| config.vault.as_deref().map(config::expand))
        .or_else(config::last_vault)
        .unwrap_or_else(|| config::home().join("Notes"));
    std::path::absolute(&root).unwrap_or(root)
}

fn load_css() {
    autark_common::app::install(include_str!("notes.css"));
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
    fn linen_rules_stay_out_of_frost_and_frost_rules_out_of_linen() {
        let css = include_str!("notes.css");
        let at = css.find("/* Frost:").expect("a Frost section");
        let (linen, frost) = css.split_at(at);
        for selector in selectors(linen) {
            assert!(selector.contains(":not(.frost)"), "{selector}");
        }
        let frost = selectors(frost);
        assert!(frost.len() > 20);
        for selector in frost {
            assert!(
                selector.starts_with("window.notes.") && selector.contains(".frost"),
                "{selector}"
            );
        }
    }
}

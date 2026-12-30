//! Language & Region: the system language (`LANG`), from the locales the system has generated. Changing it is
//! root's, so it goes through the helper with your password (see `privileged.rs`). The keyboard layouts are on the
//! Keyboard pane.

use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;

use gtk::prelude::*;

use crate::ui::live;
use crate::{privileged, ui};

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Language & Region", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let current = current_locale();
    let mut locales = installed();
    if !locales.contains(&current) && !current.is_empty() {
        locales.insert(0, current.clone());
    }
    let labels: Vec<String> = locales.iter().map(|locale| label(locale)).collect();
    let options: Vec<(&str, &str)> = locales
        .iter()
        .zip(&labels)
        .map(|(locale, label)| (locale.as_str(), label.as_str()))
        .collect();

    // What the chosen language writes, shown before and after a change of it.
    let cards = Rc::new(Cards::new());
    cards.show(&current);
    column.append(&cards.frame);

    let group = ui::group();
    let slot = ui::Slot::default();
    let language = ui::choice(&options, &current, {
        // The current locale is always one of `locales`, so a drop-down row is its place there.
        let (status, shown, slot, locales) = (
            status.clone(),
            std::rc::Rc::new(std::cell::RefCell::new(current.clone())),
            slot.clone(),
            locales.clone(),
        );
        let cards = cards.clone();
        move |locale| {
            if *shown.borrow() == locale {
                return;
            }
            let (after, wanted, slot) = (shown.clone(), locale.to_owned(), slot.clone());
            let back = locales.iter().position(|known| *known == *shown.borrow());
            privileged::apply_or(
                &status.clone(),
                "change the system language",
                &["locale", locale],
                None,
                &status,
                {
                    let cards = cards.clone();
                    move |_| {
                        cards.show(&wanted);
                        *after.borrow_mut() = wanted;
                    }
                },
                move || {
                    if let Some(back) = back {
                        slot.put_back(|dropdown: &gtk::DropDown| {
                            dropdown.set_selected(back as u32)
                        });
                    }
                },
            );
        }
    });
    slot.set(&language);
    group.append(&ui::row(
        "Language and formats",
        Some("Dates, numbers and messages"),
        &language,
    ));
    column.append(&ui::section("Language", None, &group));
    column.append(&ui::note(
        "Applies to apps you open after the change, and after you log in again.",
    ));
    column.append(&ui::note(
        "Only languages the system has generated are listed. Adding one needs an administrator.",
    ));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// The language in use, as the System page's door says it; nothing when it can't be read.
pub(super) fn current() -> Option<String> {
    let locale = current_locale();
    (!locale.is_empty()).then(|| label(&locale))
}

fn current_locale() -> String {
    let output = Command::new("localectl")
        .arg("status")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    output
        .lines()
        .find_map(|line| {
            line.split_once("LANG=")
                .map(|(_, locale)| locale.split_whitespace().next().unwrap_or("").to_owned())
        })
        .unwrap_or_default()
}

/// The UTF-8 locales `locale -a` knows, as `LANG` writes them.
fn installed() -> Vec<String> {
    let output = Command::new("locale")
        .arg("-a")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let mut found: Vec<String> = output
        .lines()
        .filter(|line| line.ends_with(".utf8") || line.ends_with(".UTF-8"))
        .map(|line| line.replace(".utf8", ".UTF-8"))
        .filter(|line| line != "C.UTF-8")
        .collect();
    found.sort();
    found.dedup();
    found
}

/// "en_US.UTF-8" as "English (US)", for the languages people are likely to look for, else by its code.
fn label(locale: &str) -> String {
    let (code, _) = locale.split_once('.').unwrap_or((locale, ""));
    let (language, region) = code.split_once('_').unwrap_or((code, ""));
    let language = match language {
        "en" => "English",
        "de" => "Deutsch",
        "fr" => "Français",
        "es" => "Español",
        "it" => "Italiano",
        "pt" => "Português",
        "nl" => "Nederlands",
        "pl" => "Polski",
        "cs" => "Čeština",
        "el" => "Ελληνικά",
        "ru" => "Русский",
        "ja" => "日本語",
        "zh" => "中文",
        "ko" => "한국어",
        "tl" | "fil" => "Filipino",
        other => other,
    };
    if region.is_empty() {
        language.to_owned()
    } else {
        format!("{language} ({region})")
    }
}

/// The three cards of the picture: how a date, a number and a button read.
struct Cards {
    frame: gtk::Overlay,
    lines: [(gtk::Label, gtk::Label); 3],
}

impl Cards {
    fn new() -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_homogeneous(true);
        row.set_margin_start(24);
        row.set_margin_end(24);
        row.set_margin_top(27);
        row.set_margin_bottom(25);
        let lines = ["Dates", "Numbers", "Messages"].map(|heading| {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
            card.add_css_class("language-card");
            let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
            words.set_valign(gtk::Align::Center);
            words.set_vexpand(true);
            let line = |text: &str, class: &str| {
                let label = gtk::Label::new(Some(text));
                label.add_css_class(class);
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                words.append(&label);
                label
            };
            line(heading, "language-heading");
            let first = line("", "language-first");
            let second = line("", "language-second");
            card.append(&words);
            row.append(&card);
            (first, second)
        });
        let frame = live::picture(live::LINE);
        frame.add_overlay(&row);
        Cards { frame, lines }
    }

    /// Writes today and a made-up sum as `locale` does. What can't be read is left empty.
    fn show(&self, locale: &str) {
        let run = |program: &str, args: &[&str]| {
            Command::new(program)
                .args(args)
                .env("LC_ALL", locale)
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let today = run("date", &["+%-d|%B|%A|%x"]);
        let date = today.as_deref().and_then(|today| {
            let [day, month, weekday, short] = today.trim().split('|').collect::<Vec<_>>()[..]
            else {
                return None;
            };
            Some((day_of(locale, day, month), format!("{weekday}, {short}")))
        });
        let said = run("locale", &["-k", "LC_NUMERIC", "LC_MONETARY"]);
        let number = said.map(|said| numbers(&keys(&said)));
        let (save, cancel) = buttons(locale);
        let written = [
            date.unwrap_or_default(),
            number.unwrap_or_default(),
            (save.to_owned(), cancel.to_owned()),
        ];
        for ((first, second), (one, two)) in self.lines.iter().zip(written) {
            first.set_label(&one);
            second.set_label(&two);
        }
    }
}

/// A day and its month in the order `locale`'s language has them.
fn day_of(locale: &str, day: &str, month: &str) -> String {
    if locale.starts_with("en_US") || locale.starts_with("en_PH") {
        format!("{month} {day}")
    } else if locale.starts_with("de_") {
        format!("{day}. {month}")
    } else {
        format!("{day} {month}")
    }
}

/// `locale -k`'s lines, quotes off.
fn keys(output: &str) -> HashMap<String, String> {
    output
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.trim_matches('"').to_owned()))
        .collect()
}

/// 1234.50 as a number and as a sum of money, by what `locale -k` said.
fn numbers(said: &HashMap<String, String>) -> (String, String) {
    let get = |key: &str| said.get(key).map_or("", String::as_str);
    let written = |point: &str, thousands: &str| {
        let point = if point.is_empty() { "." } else { point };
        format!("1{thousands}234{point}50")
    };
    let number = written(get("decimal_point"), get("thousands_sep"));
    let sum = written(get("mon_decimal_point"), get("mon_thousands_sep"));
    let symbol = get("currency_symbol");
    if symbol.is_empty() {
        return (number, sum);
    }
    let space = if get("p_sep_by_space") == "1" {
        " "
    } else {
        ""
    };
    let money = if get("p_cs_precedes") == "0" {
        format!("{sum}{space}{symbol}")
    } else {
        format!("{symbol}{space}{sum}")
    };
    (number, money)
}

/// What "Save" and "Cancel" read in `locale`'s language.
fn buttons(locale: &str) -> (&'static str, &'static str) {
    match locale.split(['_', '.']).next().unwrap_or_default() {
        "de" => ("Speichern", "Abbrechen"),
        "fr" => ("Enregistrer", "Annuler"),
        "es" => ("Guardar", "Cancelar"),
        "it" => ("Salva", "Annulla"),
        "pt" => ("Salvar", "Cancelar"),
        "nl" => ("Opslaan", "Annuleren"),
        "pl" => ("Zapisz", "Anuluj"),
        "cs" => ("Uložit", "Zrušit"),
        "el" => ("Αποθήκευση", "Ακύρωση"),
        "ru" => ("Сохранить", "Отмена"),
        "ja" => ("保存", "キャンセル"),
        "zh" => ("保存", "取消"),
        "ko" => ("저장", "취소"),
        "tl" | "fil" => ("I-save", "Kanselahin"),
        _ => ("Save", "Cancel"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locale_is_called_by_its_language_and_country() {
        assert_eq!(label("en_US.UTF-8"), "English (US)");
        assert_eq!(label("de_DE.UTF-8"), "Deutsch (DE)");
        assert_eq!(label("eo.UTF-8"), "eo");
    }

    #[test]
    fn a_day_is_written_in_the_order_its_language_has() {
        assert_eq!(day_of("en_US.UTF-8", "28", "December"), "December 28");
        assert_eq!(day_of("de_DE.UTF-8", "28", "Dezember"), "28. Dezember");
        assert_eq!(day_of("fr_FR.UTF-8", "28", "décembre"), "28 décembre");
    }

    #[test]
    fn numbers_and_money_follow_what_locale_says() {
        let american = keys(
            "decimal_point=\".\"\nthousands_sep=\",\"\nmon_decimal_point=\".\"\nmon_thousands_sep=\",\"\ncurrency_symbol=\"$\"\np_cs_precedes=1\np_sep_by_space=0\n",
        );
        assert_eq!(
            numbers(&american),
            ("1,234.50".to_owned(), "$1,234.50".to_owned())
        );
        let german = keys(
            "decimal_point=\",\"\nthousands_sep=\".\"\nmon_decimal_point=\",\"\nmon_thousands_sep=\".\"\ncurrency_symbol=\"€\"\np_cs_precedes=0\np_sep_by_space=1\n",
        );
        assert_eq!(
            numbers(&german),
            ("1.234,50".to_owned(), "1.234,50 €".to_owned())
        );
        // The C locale names no currency.
        let none = keys("decimal_point=\".\"\nthousands_sep=\"\"\ncurrency_symbol=\"\"\n");
        assert_eq!(numbers(&none), ("1234.50".to_owned(), "1234.50".to_owned()));
    }
}

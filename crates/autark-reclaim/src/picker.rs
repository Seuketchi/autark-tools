//! The picker: a small GTK window that lists what could be deleted, AUTO ticked and ASK not, and deletes what is ticked
//! when the owner presses the button. Ticking an ASK item and pressing the button asks once more, naming each of them.
//! It is what the "Free up space" notice opens, through `autark-launch`, so it needs no terminal.

use std::cell::RefCell;
use std::rc::Rc;

use autark_common::app;
use autark_common::theme::{self, Design};
use gtk::prelude::*;
use gtk::{gio, glib};

use autark_reclaim::plan::{Env, Item, System, Tier};
use autark_reclaim::run::{self, Confirmed};
use autark_reclaim::{contract, plan};

/// 4.7 GB, 120 MB.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000.0 && unit < UNITS.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// Reads the contract and finds what it offers. Slow: it measures folders.
pub fn scan(mount: Option<&str>) -> Result<(Env, Vec<Item>, Vec<String>), String> {
    let env = Env::system().map_err(|err| err.to_string())?;
    let folders = contract::folders(&env.home);
    let (entries, mut problems) = contract::load(&folders);
    if let Err(err) = contract::require_rules(&entries, &folders) {
        // A file that could not be read may be why there are none: say that too.
        return Err(std::iter::once(err)
            .chain(problems)
            .collect::<Vec<_>>()
            .join("; "));
    }
    problems.extend(env.problems.iter().cloned());
    let found = plan::plan(&env, &entries, &System);
    // On one mount only, when asked for one; tools' own storage (no device) is shown on any.
    let dev = mount
        .and_then(|mount| std::fs::metadata(mount).ok())
        .map(|meta| std::os::unix::fs::MetadataExt::dev(&meta));
    let items = found
        .items
        .into_iter()
        .filter(|item| dev.is_none() || item.dev.is_none() || item.dev == dev)
        .collect();
    Ok((env, items, problems))
}

/// The picker's own layout on the shared app sheet (autark-common's app.css), which draws the header, the cards of
/// rows, the section labels and the button. Tokens and var() only.
const CSS: &str = "
window.reclaim.frost {
  font-family: \"Geist\", \"Inter\", sans-serif;
  font-size: 13px;
}

window.reclaim.frost.app-pane .app-sheet {
  margin: 0 var(--space-2) var(--space-2);
}

window.reclaim.frost .reclaim-content {
  padding: var(--space-1);
}

window.reclaim.frost .reclaim-status {
  color: @text2;
}

window.reclaim.frost .app-row {
  min-height: 36px;
}

window.reclaim.frost .reclaim-size {
  font-size: 12px;
  color: @text2;
  font-feature-settings: \"tnum\";
}

window.reclaim.frost checkbutton {
  border-spacing: var(--space-2);
}

window.reclaim.frost check {
  border: 1px solid alpha(@text, 0.25);
  border-radius: 4px;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: @on_accent;
}

window.reclaim.frost check:hover {
  border-color: alpha(@text, 0.4);
}

window.reclaim.frost check:checked {
  border-color: @accent;
  background-color: @accent;
}
";

fn is_frost(look: &theme::Look) -> bool {
    look.theme.design == Design::Frost
}

/// What a row says beside its name: `4.7 GB · cache`.
fn detail(bytes: u64, class: &str) -> String {
    format!("{} · {class}", human(bytes))
}

pub fn run(mount: Option<String>) -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Reclaim")
        .build();
    app.connect_startup(|_| app::install(CSS));
    app.connect_activate(move |app| {
        if app.active_window().is_none() {
            build(app, mount.clone());
        }
    });
    app.run_with_args::<&str>(&[])
}

struct Row {
    item: Item,
    check: gtk::CheckButton,
}

fn build(app: &gtk::Application, mount: Option<String>) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Free up space")
        .default_width(560)
        .default_height(520)
        .build();
    window.add_css_class("reclaim");
    app::adopt(&window);
    window.add_css_class("app-pane");
    let header = app::Header::new("Free up space").maximize(false).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.add_css_class("reclaim-content");
    for set in [
        gtk::Widget::set_margin_top,
        gtk::Widget::set_margin_bottom,
        gtk::Widget::set_margin_start,
        gtk::Widget::set_margin_end,
    ] {
        set(content.upcast_ref(), 12);
    }
    let status = gtk::Label::builder()
        .label("Looking for what can go…")
        .xalign(0.0)
        .wrap(true)
        .build();
    status.add_css_class("reclaim-status");
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .build();
    let button = gtk::Button::with_label("Free up space");
    button.add_css_class("suggested-action");
    button.set_sensitive(false);
    content.append(&status);
    content.append(&scroller);
    content.append(&button);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("app-content");
    page.add_css_class("app-sheet");
    page.set_overflow(gtk::Overflow::Hidden);
    page.append(&content);
    window.set_child(Some(&page));
    // Frost: the app header and the button at its own size at the end. Linen: GTK's own title bar and a full-width
    // button, as the picker always had.
    let dress = {
        let (window, button) = (window.clone(), button.clone());
        move |look: &theme::Look| {
            let frost = is_frost(look);
            if frost {
                window.set_titlebar(Some(&header.handle));
            } else {
                window.set_titlebar(None::<&gtk::Widget>);
            }
            button.set_halign(if frost {
                gtk::Align::End
            } else {
                gtk::Align::Fill
            });
        }
    };
    dress(&theme::look());
    theme::on_change(dress);
    window.present();

    let rows: Rc<RefCell<Vec<Row>>> = Rc::default();
    let env: Rc<RefCell<Option<Env>>> = Rc::default();
    let (status_ref, list_ref, button_ref) = (status.clone(), list.clone(), button.clone());
    let (rows_ref, env_ref) = (rows.clone(), env.clone());
    glib::spawn_future_local(async move {
        let scanned = gio::spawn_blocking(move || scan(mount.as_deref())).await;
        let (found_env, items, problems) = match scanned {
            Ok(Ok(scanned)) => scanned,
            Ok(Err(err)) => return status_ref.set_label(&format!("Could not look: {err}")),
            Err(_) => return status_ref.set_label("Could not look."),
        };
        for problem in &problems {
            eprintln!("reclaim: {problem}");
        }
        // A contract file that could not be read may have been the one limiting something: nothing is offered.
        if !problems.is_empty() {
            return status_ref.set_label(&format!(
                "The contract has errors, so nothing will be removed until they are fixed:\n{}",
                problems.join("\n")
            ));
        }
        let (auto, ask): (Vec<Item>, Vec<Item>) =
            items.into_iter().partition(|item| item.tier == Tier::Auto);
        let total: u64 = auto.iter().map(|item| item.bytes).sum();
        status_ref.set_label(&if auto.is_empty() && ask.is_empty() {
            "Nothing to remove.".to_owned()
        } else {
            format!(
                "{} can go without losing anything that matters. The rest only if you say so, one by one.",
                human(total)
            )
        });
        for (heading, items) in [("Safe to remove", auto), ("Ask first", ask)] {
            if items.is_empty() {
                continue;
            }
            let title = app::section(heading);
            title.add_css_class("heading");
            list_ref.append(&title);
            // Frost: a card of rows, the size at the end of each. Linen: a tick box per item, as it always was.
            let frost = is_frost(&theme::look());
            let group = gtk::Box::new(gtk::Orientation::Vertical, 0);
            group.add_css_class("app-group");
            for item in items {
                let check = if frost {
                    gtk::CheckButton::builder()
                        .label(&item.label)
                        .hexpand(true)
                        .build()
                } else {
                    gtk::CheckButton::with_label(&format!(
                        "{}  ({}, {})",
                        item.label,
                        human(item.bytes),
                        item.class
                    ))
                };
                check.set_active(item.tier == Tier::Auto);
                if frost {
                    let size = gtk::Label::new(Some(&detail(item.bytes, &item.class)));
                    size.add_css_class("reclaim-size");
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    row.add_css_class("app-row");
                    row.append(&check);
                    row.append(&size);
                    group.append(&row);
                } else {
                    list_ref.append(&check);
                }
                rows_ref.borrow_mut().push(Row { item, check });
            }
            if frost {
                list_ref.append(&group);
            }
        }
        *env_ref.borrow_mut() = Some(found_env);
        button_ref.set_sensitive(!rows_ref.borrow().is_empty());
    });

    let window = window.clone();
    button.connect_clicked(move |button| {
        let chosen: Vec<Item> = rows
            .borrow()
            .iter()
            .filter(|row| row.check.is_active())
            .map(|row| row.item.clone())
            .collect();
        let Some(env) = env.borrow().clone() else {
            return;
        };
        let asked: Vec<&Item> = chosen
            .iter()
            .filter(|item| item.tier == Tier::Ask)
            .collect();
        if asked.is_empty() {
            return remove(button, &status, chosen, env, Confirmed::none());
        }
        // Each ticked ASK item is named again before anything of it goes.
        let names: Vec<String> = asked.iter().map(|item| item.label.clone()).collect();
        let dialog = gtk::AlertDialog::builder()
            .message("Delete these?")
            .detail(format!("{}\n\nThis cannot be undone.", names.join("\n")))
            .buttons(["Cancel", "Delete"])
            .cancel_button(0)
            .default_button(0)
            .build();
        let (button, status) = (button.clone(), status.clone());
        dialog.choose(Some(&window), gio::Cancellable::NONE, move |answer| {
            if answer.is_ok_and(|choice| choice == 1) {
                let confirmed = Confirmed::of(
                    chosen
                        .iter()
                        .filter(|i| i.tier == Tier::Ask)
                        .map(|i| i.id.clone()),
                );
                remove(&button, &status, chosen, env, confirmed);
            }
        });
    });
}

fn remove(
    button: &gtk::Button,
    status: &gtk::Label,
    chosen: Vec<Item>,
    env: Env,
    confirmed: Confirmed,
) {
    button.set_sensitive(false);
    status.set_label("Removing…");
    let (button, status) = (button.clone(), status.clone());
    glib::spawn_future_local(async move {
        let outcomes = gio::spawn_blocking(move || {
            let items: Vec<&Item> = chosen.iter().collect();
            run::execute(&env, &items, &confirmed, false, &System)
        })
        .await;
        match outcomes {
            Ok(outcomes) => {
                let freed: u64 = outcomes.iter().map(|outcome| outcome.bytes()).sum();
                let left = outcomes
                    .iter()
                    .filter(|outcome| !matches!(outcome.result, run::Result::Removed(_)))
                    .count();
                status.set_label(&if left == 0 {
                    format!("Freed {}.", human(freed))
                } else {
                    format!(
                        "Freed {}. {left} could not be removed; reclaim.log says why.",
                        human(freed)
                    )
                });
            }
            Err(_) => status.set_label("Something went wrong."),
        }
        button.set_label("Done");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_its_size_and_what_it_is() {
        assert_eq!(detail(4_700_000_000, "cache"), "4.7 GB · cache");
        assert_eq!(detail(512, "logs"), "512 B · logs");
    }

    #[test]
    fn in_frost_a_ticked_box_is_the_accent() {
        let ticked = CSS
            .split('}')
            .find_map(|rule| {
                let (head, body) = rule.split_once('{')?;
                head.split(',')
                    .any(|s| s.trim() == "window.reclaim.frost check:checked")
                    .then_some(body)
            })
            .expect("a rule for a ticked box");
        assert!(ticked.contains("background-color: @accent;"), "{ticked}");
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Reclaim.PaneTest", CSS);
        build(&app, None);
        check::spin();
        let window = app.windows().pop().expect("the window");
        let palette = theme::look().palette.clone();
        let header = check::find(&window, "app-header");
        check::pane(
            &window,
            &[&check::find(&window, "reclaim-content")],
            &[&header],
            &palette.surface,
        );
        let seen = check::inks(&window);
        assert!(seen.contains(&"Free up space".to_owned()), "{seen:?}");
    }
}

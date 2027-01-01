//! Notifications: Focus through `autark-notifyd` live, its `notifyd.toml` for how long banners stay, how many show
//! at once, and `alerts.toml` for when the processor is worth a notice. The picture follows the daemon and the banner
//! settings.
//! The daemons follow their files, so every change applies as it is made. The chime is on the Sound pane, and the lock
//! screen's text on Fingerprint & Lock.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;

use crate::{bus, config, ui};

mod picture;

#[zbus::proxy(
    interface = "org.autark.Notifications1",
    default_service = "org.autark.Notifications1",
    default_path = "/org/autark/Notifications"
)]
trait Notifications {
    fn set_focus(&self, on: bool) -> zbus::Result<()>;
    /// The daemon never signals it, so it is read each time.
    #[zbus(property(emits_changed_signal = "false"))]
    fn focus(&self) -> zbus::Result<bool>;
    /// The kept notifications: app, icon, summary, body and when.
    fn kept(&self) -> zbus::Result<Vec<(String, String, String, String, i64)>>;
}

/// The hot notice's temperature when `alerts.toml` names none, as `autark-stats` has it.
const HOT: i64 = 93;

const UNIT: &str = "autark-notifyd.service";

pub fn build() -> gtk::Widget {
    let (page, shown) = make();
    let listening = glib::spawn_future_local(follow(page.downgrade(), shown));
    // It waits on the daemon's name for good, holding the page's widgets, so it ends with the page.
    page.add_weak_ref_notify_local(move || listening.abort());
    page
}

/// The page, not yet told anything by the daemon.
fn make() -> (gtk::Widget, Rc<Shown>) {
    let (page, column) = ui::page();
    column.append(&ui::title("Notifications", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);
    let report = {
        let status = status.clone();
        Rc::new(move |result: Result<(), String>| {
            status.set_visible(result.is_err());
            if let Err(error) = result {
                status.set_label(&error);
            }
        })
    };

    let now = ui::group();
    let picture = picture::Picture::new();
    let updating = Rc::new(Cell::new(false));
    let focus = ui::switch(false, {
        let (report, updating, picture) = (report.clone(), updating.clone(), picture.clone());
        move |on| {
            if updating.get() {
                return;
            }
            let (report, picture) = (report.clone(), picture.clone());
            glib::spawn_future_local(async move {
                let result = async {
                    let proxy = NotificationsProxy::new(&bus::session().await?).await?;
                    proxy.set_focus(on).await?;
                    Ok::<_, zbus::Error>(proxy.kept().await.map_or(0, |kept| kept.len()))
                }
                .await;
                if let Ok(waiting) = result {
                    picture.heard(Some((on, waiting)));
                }
                report(result.map(drop).map_err(|error| {
                    bus::message(error, "The notification service (autark-notifyd)")
                }));
            });
        }
    });
    // Until the daemon answers there is nothing to switch.
    focus.set_sensitive(false);
    let island = config::get_bool(&config::read("island"), "enabled").unwrap_or(true);
    let waits = if island {
        "Keep banners and sounds quiet; everything waits on the Island's Notifications page (Super+Shift+N)"
    } else {
        "Keep banners and sounds quiet; with the Island off there is no list of them on the desktop, only on the lock screen"
    };
    now.append(&ui::row("Focus", Some(waits), &focus));
    column.append(&picture.frame);
    let gone = gtk::Box::new(gtk::Orientation::Vertical, 0);
    gone.set_visible(false);
    let restart = ui::button("Restart it", {
        let report = report.clone();
        move |button| {
            button.set_sensitive(false);
            let (report, button) = (report.clone(), button.clone());
            glib::spawn_future_local(async move {
                let started = gtk::gio::spawn_blocking(|| {
                    super::night::start_service(UNIT, "autark-notifyd", &[])
                })
                .await;
                report(started.unwrap_or_else(|_| Err("Couldn’t restart it.".to_owned())));
                button.set_sensitive(true);
            });
        }
    });
    restart.add_css_class("suggested");
    gone.append(&ui::notice(
        "Notifications aren’t running",
        Some("Apps can’t reach you until they do. Your choices are kept."),
        Some(&restart),
    ));
    column.append(&gone);
    column.append(&now);
    let view = Rc::new(Shown {
        picture,
        gone,
        focus,
        updating,
    });

    let shown_picture = view.picture.clone();
    let document = config::read("notifyd");
    let banners = ui::group();
    let set = {
        let report = report.clone();
        Rc::new(move |key: &'static str, value: toml_edit::Value| {
            ui::kept(
                config::edit("notifyd", |document| config::set_in(document, key, value)),
                &*report,
            )
        })
    };
    let seconds = config::get_int(&document, "banner_seconds")
        .unwrap_or(5)
        .clamp(1, 30);
    let shown = gtk::Label::new(Some(&format!("{seconds} s")));
    shown.add_css_class("value");
    shown.set_width_chars(6);
    shown.set_xalign(1.0);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let debounce = ui::Debounce::saving();
    let max = config::get_int(&document, "max_banners")
        .unwrap_or(3)
        .clamp(1, 8);
    let allowed = Rc::new(Cell::new(max as usize));
    shown_picture.arrive(max as usize);
    line.append(&ui::slider(1.0, 30.0, 1.0, seconds as f64, "", "", {
        let (shown, set) = (shown.clone(), set.clone());
        let (picture, allowed) = (shown_picture.clone(), allowed.clone());
        move |seconds| {
            picture.arrive(allowed.get());
            let seconds = seconds.round() as i64;
            shown.set_label(&format!("{seconds} s"));
            let set = set.clone();
            debounce.run(Duration::from_millis(250), move || {
                set("banner_seconds", seconds.into())
            });
        }
    }));
    line.append(&shown);
    banners.append(&ui::row(
        "Banners stay for",
        Some("When the app doesn’t say"),
        &line,
    ));

    let counts: Vec<(String, String)> = (1..=6)
        .map(|count| (count.to_string(), count.to_string()))
        .collect();
    let counts: Vec<(&str, &str)> = counts
        .iter()
        .map(|(value, label)| (value.as_str(), label.as_str()))
        .collect();
    banners.append(&ui::row(
        "Banners at once",
        Some("Older ones leave the screen and are kept"),
        &ui::choice(&counts, &max.to_string(), {
            let set = set.clone();
            let picture = shown_picture.clone();
            move |count| {
                let count = count.parse::<i64>().unwrap_or(3);
                allowed.set(count as usize);
                picture.arrive(count as usize);
                set("max_banners", count.into())
            }
        }),
    ));
    column.append(&ui::section("Banners", None, &banners));

    let document = config::read("alerts");
    let alerts = ui::group();
    let set = {
        let report = report.clone();
        Rc::new(move |key: &'static str, value: toml_edit::Value| {
            ui::kept(
                config::edit("alerts", |document| config::set_in(document, key, value)),
                &*report,
            )
        })
    };
    let number = |key: &str, default: i64, low: i64, high: i64| {
        config::get_int(&document, key)
            .unwrap_or(default)
            .clamp(low, high)
    };
    // A number from the file that is not one of the usual steps is offered too, so the box shows what is in effect.
    let numbers = |key: &'static str, current: i64, steps: &[i64], label: fn(i64) -> String| {
        let options: Vec<(String, String)> = steps_with(steps, current)
            .into_iter()
            .map(|step| (step.to_string(), label(step)))
            .collect();
        let options: Vec<(&str, &str)> = options
            .iter()
            .map(|(value, label)| (value.as_str(), label.as_str()))
            .collect();
        let set = set.clone();
        ui::choice(&options, &current.to_string(), move |value| {
            if let Ok(value) = value.parse::<i64>() {
                set(key, value.into());
            }
        })
    };
    alerts.append(&ui::row(
        "Overloaded processor",
        Some("Tell me when apps have been waiting for the processor for a while"),
        &ui::switch(config::get_bool(&document, "cpu").unwrap_or(true), {
            let set = set.clone();
            move |on| set("cpu", on.into())
        }),
    ));
    alerts.append(&ui::row(
        "Overloaded when apps wait",
        Some("Share of ten seconds that apps spent waiting for a processor"),
        &numbers(
            "cpu_pressure",
            number("cpu_pressure", 50, 10, 100),
            &[20, 30, 40, 50, 60, 70, 80, 90, 100],
            |percent| format!("{percent}%"),
        ),
    ));
    alerts.append(&ui::row(
        "For at least",
        Some("Without a break, before it counts"),
        &numbers(
            "cpu_minutes",
            number("cpu_minutes", 2, 1, 60),
            &[1, 2, 3, 5, 10, 15, 30],
            minutes,
        ),
    ));
    alerts.append(&ui::row(
        "Hot processor",
        Some("Tell me when the processor runs hot"),
        &ui::switch(
            config::get_bool(&document, "temperature").unwrap_or(true),
            {
                let set = set.clone();
                move |on| set("temperature", on.into())
            },
        ),
    ));
    alerts.append(&ui::row(
        "Hot at",
        Some("The hottest processor sensor"),
        &numbers(
            "temperature_celsius",
            number("temperature_celsius", HOT, 50, 120),
            &[70, 75, 80, 85, 90, 95, 100, 105, 110],
            |degrees| format!("{degrees} °C"),
        ),
    ));
    alerts.append(&ui::row(
        "Check the temperature every",
        Some("A longer wait costs less power"),
        &numbers(
            "temperature_check",
            number("temperature_check", 60, 60, 3600),
            &[60, 120, 300, 600, 900, 1800, 3600],
            wait_label,
        ),
    ));
    column.append(&ui::section("System alerts", None, &alerts));
    ui::status_at_top(&column, &status);
    (page.upcast(), view)
}

/// What the page shows of the daemon.
struct Shown {
    picture: Rc<picture::Picture>,
    /// The notice that it isn't running, with "Restart it".
    gone: gtk::Box,
    focus: gtk::Switch,
    /// Set while the switch is moved to match the daemon, so that isn't sent back as a change.
    updating: Rc<Cell<bool>>,
}

impl Shown {
    /// What the daemon said (Focus, and how many wait), or `None` when it isn't running.
    fn heard(&self, daemon: Option<(bool, usize)>) {
        self.gone.set_visible(daemon.is_none());
        self.focus.set_sensitive(daemon.is_some());
        if let Some((focus, _)) = daemon {
            self.updating.set(true);
            self.focus.set_active(focus);
            self.updating.set(false);
        }
        self.picture.heard(daemon);
    }
}

async fn read(proxy: &NotificationsProxy<'_>) -> Option<(bool, usize)> {
    let focus = proxy.focus().await.ok()?;
    Some((focus, proxy.kept().await.map_or(0, |kept| kept.len())))
}

/// Keeps the page in step with the daemon: asks when it starts or stops, and each time the page is shown again.
async fn follow(page: glib::WeakRef<gtk::Widget>, shown: Rc<Shown>) {
    let asked = async {
        let proxy = NotificationsProxy::new(&bus::session().await?).await?;
        let owners = proxy.inner().receive_owner_changed().await?;
        Ok::<_, zbus::Error>((proxy, owners))
    }
    .await;
    let Ok((proxy, mut owners)) = asked else {
        shown.heard(None);
        return;
    };
    if let Some(page) = page.upgrade() {
        let (proxy, shown) = (proxy.clone(), shown.clone());
        page.connect_map(move |_| {
            let (proxy, shown) = (proxy.clone(), shown.clone());
            glib::spawn_future_local(async move { shown.heard(read(&proxy).await) });
        });
    }
    loop {
        shown.heard(read(&proxy).await);
        if owners.next().await.is_none() {
            return;
        }
    }
}

/// `steps`, with `current` among them, in order.
fn steps_with(steps: &[i64], current: i64) -> Vec<i64> {
    let mut all = steps.to_vec();
    if !all.contains(&current) {
        all.push(current);
        all.sort_unstable();
    }
    all
}

/// A wait in seconds, in minutes when it is whole ones.
fn wait_label(count: i64) -> String {
    if count % 60 == 0 {
        minutes(count / 60)
    } else {
        format!("{count} seconds")
    }
}

fn minutes(count: i64) -> String {
    if count == 1 {
        "1 minute".to_owned()
    } else {
        format!("{count} minutes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::settle;

    fn under(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![widget.clone()];
        let mut child = widget.first_child();
        while let Some(next) = child {
            found.extend(under(&next));
            child = next.next_sibling();
        }
        found
    }

    /// The labels on screen.
    fn said(page: &gtk::Widget) -> Vec<String> {
        under(page)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| {
                label.is_mapped()
                    && std::iter::successors(Some(label.clone().upcast::<gtk::Widget>()), |w| {
                        w.parent()
                    })
                    .all(|w| w.opacity() > 0.01)
            })
            .map(|label| label.text().to_string())
            .collect()
    }

    /// The page in a window, with `notifyd` as its notifyd.toml.
    fn open(notifyd: &str) -> (gtk::Window, gtk::Widget, Rc<Shown>) {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        let config = std::path::PathBuf::from(home).join(".config/autark");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("notifyd.toml"), notifyd).unwrap();
        let _ = std::fs::remove_file(config.join("alerts.toml"));
        gtk::init().expect("a display");
        crate::load_css();
        let (page, shown) = make();
        let window = gtk::Window::new();
        window.set_default_size(700, 1400);
        window.set_child(Some(&page));
        window.present();
        (window, page, shown)
    }

    #[test]
    #[ignore = "needs a display and a private bus"]
    fn a_page_thrown_away_is_not_held_by_the_task_that_listens() {
        gtk::init().expect("a display");
        let page = build();
        settle(500);
        let switch = under(&page)
            .into_iter()
            .find_map(|widget| widget.downcast::<gtk::Switch>().ok())
            .expect("the Focus switch")
            .downgrade();
        drop(page);
        settle(500);
        assert!(switch.upgrade().is_none());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_picture_shows_as_many_banners_as_may_stand_at_once() {
        for (config, apps) in [
            ("", &["Viber", "Files", "Notes"][..]),
            ("max_banners = 1\n", &["Viber"][..]),
        ] {
            let (window, page, shown) = open(config);
            shown.heard(Some((false, 0)));
            settle(500);
            let said = said(&page);
            for app in ["Viber", "Files", "Notes", "Web"] {
                assert_eq!(
                    said.iter().any(|s| s == app),
                    apps.contains(&app),
                    "{app}: {said:?}"
                );
            }
            window.close();
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn under_focus_the_picture_says_how_many_wait() {
        let (window, page, shown) = open("");
        shown.heard(Some((true, 3)));
        settle(600);
        let words = said(&page);
        assert!(words.iter().any(|s| s == "3 waiting"), "{words:?}");
        assert!(
            !words.iter().any(|s| s.contains("centre")),
            "there is no centre any more: {words:?}"
        );
        assert!(
            !words.iter().any(|s| s == "Files"),
            "behind the newest, no words: {words:?}"
        );
        shown.heard(Some((true, 0)));
        settle(600);
        assert!(said(&page).iter().any(|s| s == "Nothing waiting"));
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_focus_row_points_to_the_islands_list_only_while_there_is_an_island() {
        let file = config::path("island");
        assert!(file.starts_with("/tmp"), "not the real {}", file.display());
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        for (island, words) in [
            (
                "enabled = false\n",
                "Keep banners and sounds quiet; with the Island off there is no list of them on the desktop, only on the lock screen",
            ),
            (
                "enabled = true\n",
                "Keep banners and sounds quiet; everything waits on the Island's Notifications page (Super+Shift+N)",
            ),
        ] {
            std::fs::write(&file, island).unwrap();
            let (window, page, _shown) = open("");
            settle(500);
            let said = said(&page);
            assert!(said.iter().any(|s| s == words), "{island}: {said:?}");
            window.close();
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn with_no_daemon_the_page_says_so_and_offers_to_restart_it() {
        let (window, page, shown) = open("");
        shown.heard(None);
        settle(500);
        let words = said(&page);
        for text in [
            "Notifications aren’t running",
            "Apps can’t reach you until they do. Your choices are kept.",
            "Restart it",
            // What is set stays in reach.
            "Banners stay for",
        ] {
            assert!(words.iter().any(|s| s == text), "{text}: {words:?}");
        }
        assert!(
            !words.iter().any(|s| s == "Viber"),
            "no banner arrives: {words:?}"
        );
        window.close();
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn with_no_file_hot_is_the_daemons_own_93_degrees() {
        let (window, page, _shown) = open("");
        settle(300);
        let words = said(&page);
        assert!(words.iter().any(|s| s == "93 °C"), "{words:?}");
        window.close();
    }

    #[test]
    fn a_value_from_the_file_between_the_steps_is_offered_in_its_place() {
        assert_eq!(steps_with(&[1, 2, 5], 2), [1, 2, 5]);
        assert_eq!(steps_with(&[1, 2, 5], 3), [1, 2, 3, 5]);
        assert_eq!(steps_with(&[1, 2, 5], 90), [1, 2, 5, 90]);
    }

    #[test]
    fn minutes_are_said_in_the_singular_once() {
        assert_eq!(minutes(1), "1 minute");
        assert_eq!(minutes(15), "15 minutes");
        assert_eq!(wait_label(60), "1 minute");
        assert_eq!(wait_label(300), "5 minutes");
        assert_eq!(wait_label(90), "90 seconds");
    }
}

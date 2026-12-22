//! The Apps view: every installed app as an icon and a name, in alphabetical order, for when you don't
//! know what to type. It takes the place of the results while it shows, and typing goes back to them.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;

use crate::speak;

/// The `X-Autark-Box` key a launcher can carry to say which box its app runs in.
const BOX_KEY: &str = "X-Autark-Box";

/// The desktop id `autark-box.sh` gives the untrusted box's launchers (`untrusted-viber.desktop`).
const UNTRUSTED_PREFIX: &str = "untrusted-";

/// Whether an app runs in the untrusted box, from its desktop id and its `X-Autark-Box` key. Both are written by root's
/// scripts, and a wrong guess towards "untrusted" only adds a warning.
pub fn is_untrusted(id: Option<&str>, box_key: Option<&str>) -> bool {
    id.is_some_and(|id| id.starts_with(UNTRUSTED_PREFIX))
        || box_key.is_some_and(|key| key.trim() == "untrusted")
}

/// [`is_untrusted`] for an app from the launcher's list.
pub fn untrusted(app: &gio::AppInfo) -> bool {
    let id = app.id();
    let key = id.as_deref().and_then(box_key);
    is_untrusted(id.as_deref(), key.as_deref())
}

/// The `X-Autark-Box` of the desktop entry with this id, from the folder GIO takes it from: the user's first, then the system's.
fn box_key(id: &str) -> Option<String> {
    let dirs = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
    for dir in dirs {
        let path = dir.join("applications").join(id);
        if !path.is_file() {
            continue;
        }
        let file = glib::KeyFile::new();
        file.load_from_file(&path, glib::KeyFileFlags::NONE).ok()?;
        return file.string("Desktop Entry", BOX_KEY).ok().map(Into::into);
    }
    None
}

/// The words under an untrusted app's name in the launcher.
pub const UNTRUSTED_MARK: &str = "untrusted box";

/// The name to show for an app: its own, and for an untrusted one the mark as well.
pub fn title(name: &str, untrusted: bool) -> String {
    if untrusted {
        format!("{name} ({UNTRUSTED_MARK})")
    } else {
        name.to_string()
    }
}

/// [`title`] for an app from the launcher's list.
pub fn app_title(app: &gio::AppInfo) -> String {
    title(&app.display_name(), untrusted(app))
}

pub struct Grid {
    pub root: gtk::ScrolledWindow,
    flow: gtk::FlowBox,
    apps: RefCell<Vec<gio::AppInfo>>,
}

impl Grid {
    /// `open` is called with the app that was clicked or chosen with Enter.
    pub fn new(open: impl Fn(&gio::AppInfo) + 'static) -> Rc<Self> {
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .homogeneous(true)
            .min_children_per_line(4)
            .max_children_per_line(6)
            .row_spacing(4)
            .column_spacing(4)
            .valign(gtk::Align::Start)
            .build();
        flow.add_css_class("app-grid");
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            // A flow box reports the height of its narrowest layout, so without a floor the rows that wrap
            // below the first two are cut off.
            .min_content_height(340)
            .max_content_height(520)
            .propagate_natural_height(true)
            .child(&flow)
            .build();
        root.add_css_class("apps");
        root.set_visible(false);
        let grid = Rc::new(Self {
            root,
            flow,
            apps: RefCell::default(),
        });
        grid.flow.connect_child_activated({
            let grid = Rc::downgrade(&grid);
            move |_, child| {
                let Some(grid) = grid.upgrade() else { return };
                let app = usize::try_from(child.index())
                    .ok()
                    .and_then(|index| grid.apps.borrow().get(index).cloned());
                if let Some(app) = app {
                    open(&app);
                }
            }
        });
        grid
    }

    /// Shows `apps`, which the caller has sorted.
    pub fn fill(&self, apps: Vec<gio::AppInfo>) {
        self.flow.remove_all();
        for app in &apps {
            let icon = match app.icon() {
                Some(icon) => gtk::Image::from_gicon(&icon),
                None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
            };
            icon.set_pixel_size(48);
            let name = gtk::Label::builder()
                .label(app.display_name())
                .max_width_chars(12)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 6);
            tile.add_css_class("app-tile");
            tile.append(&icon);
            tile.append(&name);
            // The name is cut short in the tile, so the mark gets a line of its own.
            let untrusted = untrusted(app);
            if untrusted {
                let mark = gtk::Label::new(Some(UNTRUSTED_MARK));
                mark.add_css_class("app-box");
                tile.add_css_class("untrusted");
                tile.append(&mark);
            }
            // Only the untrusted mark gets a tooltip, its name alone: descriptions popped up over the names around them.
            tile.set_tooltip_text(untrusted.then(|| app_title(app)).as_deref());
            self.flow.append(&tile);
            // The cell around the tile is what takes the focus and the click.
            if let Some(cell) = tile.parent() {
                speak::name(&cell, &format!("Open {}", app_title(app)));
            }
        }
        *self.apps.borrow_mut() = apps;
    }

    /// Moves the keyboard to the first app, for the arrow keys to carry on from.
    pub fn focus(&self) {
        if let Some(first) = self.flow.child_at_index(0) {
            self.flow.select_child(&first);
            first.grab_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Index;
    use std::path::Path;

    const CHILD: &str = "AUTARK_TEST_APPS_CHILD";

    fn desktop(name: &str, exec: &str, extra: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nIcon=application-x-executable\n{extra}"
        )
    }

    #[test]
    fn the_untrusted_boxs_apps_are_recognised() {
        assert!(is_untrusted(Some("untrusted-viber.desktop"), None));
        assert!(is_untrusted(Some("anything.desktop"), Some("untrusted")));
        assert!(is_untrusted(None, Some("untrusted")));
    }

    #[test]
    fn other_apps_are_not() {
        assert!(!is_untrusted(Some("firefox.desktop"), None));
        assert!(!is_untrusted(
            Some("ubuntu-firefox.desktop"),
            Some("ubuntu")
        ));
        assert!(!is_untrusted(Some("not-untrusted-at-all.desktop"), None));
        assert!(!is_untrusted(None, None));
    }

    #[test]
    fn an_untrusted_apps_title_says_so() {
        assert_eq!(title("Viber", false), "Viber");
        assert_eq!(title("Viber", true), format!("Viber ({UNTRUSTED_MARK})"));
    }

    /// GIO reads `$XDG_DATA_HOME` once per process, so this runs `listed_in_a_fresh_process` with a folder of its own.
    #[test]
    fn desktop_files_in_the_users_applications_folder_are_listed_and_the_untrusted_one_is_marked() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("launcher-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let apps = root.join("data/applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(root.join("system")).unwrap();
        // What distrobox-export writes for the ubuntu box, and what autark-box.sh writes for the untrusted one, with /bin/sh in
        // place of distrobox-enter and autark-box.sh: GIO leaves out an entry whose program is not there.
        let files = [
            (
                "ubuntu-firefox.desktop",
                desktop(
                    "Firefox (on ubuntu)",
                    "/bin/sh -n ubuntu -- /usr/bin/firefox %u",
                    "",
                ),
            ),
            (
                "untrusted-viber.desktop",
                desktop("Viber", "\"/bin/sh\" run", "Comment=Viber in its own box\n"),
            ),
            (
                "hidden-helper.desktop",
                desktop("Helper", "helper", "NoDisplay=true\n"),
            ),
        ];
        for (name, text) in files {
            std::fs::write(apps.join(name), text).unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "apps::tests::listed_in_a_fresh_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_DATA_DIRS", root.join("system"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    fn listed_in_a_fresh_process() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let mut index = Index::load();
        index.refresh();
        let listed: Vec<(String, bool)> = index
            .all_apps()
            .iter()
            .map(|app| (app.id().unwrap().to_string(), untrusted(app)))
            .collect();
        assert_eq!(
            listed,
            [
                ("ubuntu-firefox.desktop".to_string(), false),
                ("untrusted-viber.desktop".to_string(), true),
            ]
        );
    }
}

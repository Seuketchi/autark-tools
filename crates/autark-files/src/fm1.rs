//! `org.freedesktop.FileManager1` on the session bus, so "Show in Folder" in other apps (a
//! browser's downloads, a mail client's attachments) lands in Files with the file selected
//! (FILES-11). It is served with GIO's own bus code on the main loop, so there is no thread and
//! nothing woken while the app is idle.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::{gio, glib};

use crate::App;
use crate::menus::Ctx;
use crate::open;
use crate::window::Window;

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItems">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItemProperties">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
  </interface>
</node>"#;

thread_local! {
    /// The bus name, once asked for: kept so it is held as long as the app runs.
    static OWNER: RefCell<Option<gio::OwnerId>> = const { RefCell::new(None) };
}

/// Nothing to do per window: the name is taken once, with the app (see `serve`).
pub fn install(_win: &Rc<Window>) {}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// Takes the bus name when the app starts, and serves the three methods on it, so a call made to
/// the activation file's `autark-files --gapplication-service` finds it as soon as it is up.
pub fn serve(app: &gtk::Application, shared: &Rc<App>) {
    if OWNER.with(|owner| owner.borrow().is_some()) {
        return;
    }
    let (app, shared) = (app.clone(), shared.clone());
    let id = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
        move |connection, _| register(&connection, &app, &shared),
        |_, _| {},
        |_, _| {},
    );
    OWNER.with(|owner| *owner.borrow_mut() = Some(id));
}

/// The local paths of `uris`: a `file:` URI with no other host, its escapes undone; and the URIs
/// that aren't (`sftp:`, a share on another machine), which have no place here.
pub fn paths_of(uris: &[String]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut local, mut other) = (Vec::new(), Vec::new());
    for uri in uris {
        match glib::filename_from_uri(uri) {
            Ok((path, host))
                if host
                    .as_ref()
                    .is_none_or(|h| h.is_empty() || h == "localhost") =>
            {
                local.push(path);
            }
            _ => other.push(uri.clone()),
        }
    }
    (local, other)
}

fn register(connection: &gio::DBusConnection, app: &gtk::Application, shared: &Rc<App>) {
    let Some(info) = gio::DBusNodeInfo::for_xml(INTERFACE)
        .ok()
        .and_then(|info| info.lookup_interface(NAME))
    else {
        return;
    };
    let (app, shared) = (app.clone(), shared.clone());
    let registered = connection
        .register_object(PATH, &info)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let Some((uris, startup)) = parameters.get::<(Vec<String>, String)>() else {
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "Expected a list of URIs and a startup id",
                );
                return;
            };
            show(&app, &shared, method, &uris, &startup);
            invocation.return_value(None);
        })
        .build();
    if let Err(err) = registered {
        eprintln!("autark-files: can't serve {NAME}: {err}");
    }
}

/// What a call does: ShowFolders opens each folder, ShowItems opens each item's folder with the
/// item selected, ShowItemProperties does that and then opens Get Info on it.
fn show(app: &gtk::Application, shared: &Rc<App>, method: &str, uris: &[String], startup: &str) {
    let (paths, skipped) = paths_of(uris);
    let items = method != "ShowFolders";
    let last = open::show_all(app, shared, paths, items, &skipped, startup);
    if method == "ShowItemProperties"
        && let Some((window, 1)) = last
    {
        gio::prelude::ActionGroupExt::activate_action(&window.window, "get-info", None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uris(list: &[&str]) -> Vec<String> {
        list.iter().map(|uri| (*uri).to_owned()).collect()
    }

    #[test]
    fn local_file_uris_become_paths_and_the_rest_are_set_aside() {
        let (local, other) = paths_of(&uris(&[
            "file:///home/a/My%20Files/doc.txt",
            "file://localhost/tmp/x",
            "http://example.com/a",
            "sftp://host/home/a",
            "file://otherhost/share/x",
            "not a uri",
        ]));
        assert_eq!(
            local,
            vec![
                PathBuf::from("/home/a/My Files/doc.txt"),
                PathBuf::from("/tmp/x"),
            ]
        );
        assert_eq!(
            other,
            uris(&[
                "http://example.com/a",
                "sftp://host/home/a",
                "file://otherhost/share/x",
                "not a uri",
            ])
        );
        assert_eq!(paths_of(&[]), (vec![], vec![]));
    }

    #[test]
    fn the_interface_declares_the_three_methods() {
        let info = gio::DBusNodeInfo::for_xml(INTERFACE).unwrap();
        let interface = info.lookup_interface(NAME).unwrap();
        for method in ["ShowFolders", "ShowItems", "ShowItemProperties"] {
            assert!(interface.lookup_method(method).is_some(), "{method}");
        }
    }
}

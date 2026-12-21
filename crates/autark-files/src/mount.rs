//! Mounting and ejecting drives from the window, through UDisks2 (FILES-10). A click on a drive
//! that is plugged in but not mounted mounts it and opens it; Eject unmounts and powers off (or
//! ejects). The state comes from UDisks2's signals, not from polling, and it is the system bus's:
//! `DBUS_SYSTEM_BUS_ADDRESS` is honoured, which is how a test points it at a fake. Without
//! UDisks2 nothing is listed beyond the mount table, and Eject runs `umount`, as it always did.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::{gio, glib};
use zbus::export::futures_core::Stream;
use zbus::{OwnedVariant, Variant};

use crate::App;
use crate::drives::{self, Then};
use crate::menus::Ctx;
use crate::nav::{self, Location};
use crate::window::Window;
use crate::{listing, sidebar};

pub const ACTIONS: &[&str] = &["mount", "eject"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

thread_local! {
    static STARTED: Cell<bool> = const { Cell::new(false) };
    /// The connection to UDisks2, once it answered.
    static CONNECTION: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) };
}

pub fn install(win: &Rc<Window>) {
    win.add_path_action("eject", eject);
    win.add_path_action("mount", mount);
    start(&win.app);
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// The next item of `stream` if there is one ready, without waiting.
async fn ready<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| match Pin::new(&mut *stream).poll_next(cx) {
        std::task::Poll::Ready(item) => std::task::Poll::Ready(item),
        std::task::Poll::Pending => std::task::Poll::Ready(None),
    })
    .await
}

/// Whether a signal from UDisks2 can change what the sidebar shows: objects coming and going,
/// and the properties of a drive, a block device or a file system (its mount points) changing.
fn relevant(member: &str, interface: Option<&str>) -> bool {
    match member {
        "InterfacesAdded" | "InterfacesRemoved" => true,
        "PropertiesChanged" => interface.is_some_and(|name| {
            name == FILESYSTEM || name == DRIVE || name == "org.freedesktop.UDisks2.Block"
        }),
        _ => false,
    }
}

async fn fetch(connection: &zbus::Connection) -> zbus::Result<drives::Snapshot> {
    let manager = zbus::fdo::ObjectManagerProxy::builder(connection)
        .destination(SERVICE)
        .path(ROOT)
        .build()
        .await?;
    let objects: drives::Managed = manager
        .get_managed_objects()
        .await?
        .into_iter()
        .map(|(object, interfaces)| {
            let interfaces = interfaces
                .into_iter()
                .map(|(name, props)| (name.to_string(), props))
                .collect();
            (object.to_string(), interfaces)
        })
        .collect();
    Ok(drives::snapshot_of(&objects))
}

/// Takes in what UDisks2 says now and has every window's sidebar show it, when it changed.
fn apply(app: &App, snapshot: drives::Snapshot) {
    if drives::set_snapshot(snapshot) {
        app.each_window(sidebar::refresh);
    }
}

/// What a message on the bus means for the list.
enum Event {
    /// Something about the drives changed: look again.
    Changed,
    /// UDisks2 has a new owner (it started, or restarted): look again.
    Appeared,
    /// UDisks2 went away: nothing is plugged in as far as it can tell.
    Gone,
    Nothing,
}

fn event_of(message: &zbus::Message) -> Event {
    let header = message.header();
    let Some(member) = header.member() else {
        return Event::Nothing;
    };
    let body = message.body();
    match member.as_str() {
        "NameOwnerChanged" => match body.deserialize::<(String, String, String)>() {
            Ok((name, _, new)) if name == SERVICE => {
                if new.is_empty() {
                    Event::Gone
                } else {
                    Event::Appeared
                }
            }
            _ => Event::Nothing,
        },
        "PropertiesChanged" => {
            let interface = body
                .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
                .ok()
                .map(|(interface, _, _)| interface);
            if relevant("PropertiesChanged", interface.as_deref()) {
                Event::Changed
            } else {
                Event::Nothing
            }
        }
        other if relevant(other, None) => Event::Changed,
        _ => Event::Nothing,
    }
}

/// The next message from either stream, waiting for one.
async fn either<A, B, T>(first: &mut A, second: &mut B) -> Option<T>
where
    A: Stream<Item = T> + Unpin,
    B: Stream<Item = T> + Unpin,
{
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(item) = Pin::new(&mut *first).poll_next(cx) {
            return std::task::Poll::Ready(item);
        }
        Pin::new(&mut *second).poll_next(cx)
    })
    .await
}

/// Starts following UDisks2, once for the app. UDisks2 not being there yet is not the end of it: the
/// bus says when it appears.
fn start(app: &Rc<App>) {
    if STARTED.with(|started| started.replace(true)) {
        return;
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        let Ok(connection) = zbus::Connection::system().await else {
            return;
        };
        CONNECTION.with(|slot| *slot.borrow_mut() = Some(connection.clone()));
        let signals = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(SERVICE)
            .build();
        let owner = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .arg(0, SERVICE)
            .build();
        let (Ok(signals), Ok(owner)) = (signals, owner) else {
            return;
        };
        let (Ok(mut signals), Ok(mut owner)) = (
            zbus::MessageStream::for_match_rule(signals, &connection, None).await,
            zbus::MessageStream::for_match_rule(owner, &connection, None).await,
        ) else {
            return;
        };
        // No UDisks2 yet (or it won't answer): the list stays the mount table's until it shows up.
        if let Ok(first) = fetch(&connection).await {
            apply(&app, first);
        }
        while let Some(message) = either(&mut signals, &mut owner).await {
            let mut event = message.as_ref().map_or(Event::Nothing, event_of);
            // A plug brings a dozen signals: let them arrive, and look once.
            glib::timeout_future(Duration::from_millis(150)).await;
            while let Some(more) = ready(&mut signals).await {
                // The last thing that happened is what is true now.
                if let Ok(more) = more
                    && !matches!(event_of(&more), Event::Nothing)
                {
                    event = event_of(&more);
                }
            }
            match event {
                Event::Changed | Event::Appeared => {
                    if let Ok(snapshot) = fetch(&connection).await {
                        apply(&app, snapshot);
                    }
                }
                Event::Gone => apply(&app, drives::Snapshot::default()),
                Event::Nothing => {}
            }
        }
    });
}

/// What went wrong, in the words UDisks2 gave when it gave any.
fn reason(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(description), _) => description.clone(),
        other => other.to_string(),
    }
}

/// The D-Bus name of the error UDisks2 answered with, if it answered.
fn name_of(error: &zbus::Error) -> Option<&str> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    }
}

/// The failures that are not just "it didn't work".
#[derive(Debug, PartialEq)]
enum Failure {
    /// The volume is mounted already: show where.
    AlreadyMounted,
    /// The user closed the authentication dialog: they know, so say nothing.
    Dismissed,
    Other,
}

fn failure(name: Option<&str>) -> Failure {
    match name {
        Some("org.freedesktop.UDisks2.Error.AlreadyMounted") => Failure::AlreadyMounted,
        Some("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed") => Failure::Dismissed,
        _ => Failure::Other,
    }
}

async fn call<B>(
    connection: &zbus::Connection,
    object: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let proxy =
        zbus::Proxy::new(connection, SERVICE, object.to_owned(), interface.to_owned()).await?;
    proxy.call_method(method, body).await
}

/// No options: UDisks2's own defaults.
fn no_options() -> (HashMap<&'static str, Variant<'static>>,) {
    (HashMap::new(),)
}

/// Mounts the volume at `object` (a drive that is plugged in and not mounted) and opens it.
fn mount(win: &Window, object: &str) {
    let (me, object) = (win.me.clone(), object.to_owned());
    glib::spawn_future_local(async move {
        let Some(this) = me.upgrade() else { return };
        let name = drives::snapshot()
            .volumes
            .iter()
            .find(|volume| volume.object == object)
            .map_or_else(|| "the drive".to_owned(), |volume| volume.name.clone());
        let Some(connection) = CONNECTION.with(|slot| slot.borrow().clone()) else {
            listing::say(&this, "Can't mount: the disks service isn't running", None);
            return;
        };
        let reply = call(&connection, &object, FILESYSTEM, "Mount", &no_options()).await;
        let Some(this) = me.upgrade() else { return };
        match reply.and_then(|message| message.body().deserialize::<String>()) {
            Ok(path) => nav::go(&this, Location::Folder(PathBuf::from(path)), true),
            Err(error) => match failure(name_of(&error)) {
                Failure::Dismissed => {}
                Failure::AlreadyMounted => {
                    // Mounted somewhere (by someone else, or a moment ago): go there.
                    if let Ok(snapshot) = fetch(&connection).await {
                        apply(&this.app, snapshot);
                    }
                    let there = drives::snapshot()
                        .volumes
                        .iter()
                        .find(|volume| volume.object == object)
                        .and_then(|volume| volume.mount.clone());
                    match there {
                        Some(path) => nav::go(&this, Location::Folder(path), true),
                        None => listing::say(
                            &this,
                            &format!("Couldn't mount “{name}”: {}", reason(&error)),
                            None,
                        ),
                    }
                }
                Failure::Other => listing::say(
                    &this,
                    &format!("Couldn't mount “{name}”: {}", reason(&error)),
                    None,
                ),
            },
        }
    });
}

fn eject(win: &Window, path: &str) {
    let (me, path) = (win.me.clone(), PathBuf::from(path));
    match drives::release(&drives::snapshot(), &path) {
        Some(release) => {
            // Unmounting writes out what is still cached, which can take a while after a big copy.
            listing::say_while(
                win,
                &format!("Ejecting “{}”, don't unplug it yet…", release.name),
            );
            glib::spawn_future_local(async move {
                let Some(connection) = CONNECTION.with(|slot| slot.borrow().clone()) else {
                    return;
                };
                let unmounted = call(
                    &connection,
                    &release.unmount,
                    FILESYSTEM,
                    "Unmount",
                    &no_options(),
                )
                .await;
                let Some(this) = me.upgrade() else { return };
                if let Err(error) = unmounted {
                    if failure(name_of(&error)) != Failure::Dismissed {
                        listing::say(
                            &this,
                            &format!("Couldn't eject “{}”: {}", release.name, reason(&error)),
                            None,
                        );
                    }
                    return;
                }
                // An unlocked encrypted volume is locked again: a drive with it still open won't power off.
                if let Some(lock) = &release.lock
                    && let Err(error) =
                        call(&connection, lock, ENCRYPTED, "Lock", &no_options()).await
                {
                    ejected(
                        &this,
                        &path,
                        &format!(
                            "Unmounted “{}”, but couldn't lock it: {}",
                            release.name,
                            reason(&error)
                        ),
                    );
                    return;
                }
                let Some((drive, then)) = &release.then else {
                    let text = if release.last {
                        "Ejected; it's safe to unplug".to_owned()
                    } else {
                        format!("Unmounted “{}”", release.name)
                    };
                    ejected(&this, &path, &text);
                    return;
                };
                let method = match then {
                    Then::PowerOff => "PowerOff",
                    Then::Eject => "Eject",
                };
                match call(&connection, drive, DRIVE, method, &no_options()).await {
                    Ok(_) => ejected(&this, &path, "Ejected; it's safe to unplug"),
                    // It is unmounted, so the folder is gone either way.
                    Err(error) if failure(name_of(&error)) == Failure::Dismissed => {
                        ejected(&this, &path, &format!("Unmounted “{}”", release.name));
                    }
                    Err(error) => ejected(
                        &this,
                        &path,
                        &format!(
                            "Unmounted “{}”, but couldn't power it off: {}",
                            release.name,
                            reason(&error)
                        ),
                    ),
                }
            });
        }
        None => {
            listing::say_while(win, "Ejecting, don't unplug it yet…");
            umount(me, path);
        }
    }
}

/// What follows a drive going: out of it if the window was in it, the sidebars redone, and a
/// word that it's done.
fn ejected(win: &Window, path: &Path, message: &str) {
    if win.folder().is_some_and(|folder| folder.starts_with(path)) {
        nav::go(win, Location::Folder(glib::home_dir()), false);
    }
    win.app.each_window(sidebar::refresh);
    listing::say(win, message, None);
}

/// Eject for a mount UDisks2 doesn't know (or without UDisks2): `umount`.
fn umount(me: Weak<Window>, path: PathBuf) {
    glib::spawn_future_local(async move {
        let target = path.clone();
        let result =
            gio::spawn_blocking(move || std::process::Command::new("umount").arg(&target).output())
                .await;
        let Some(this) = me.upgrade() else { return };
        match result {
            Ok(Ok(output)) if output.status.success() => {
                ejected(&this, &path, "Ejected; it's safe to unplug");
            }
            Ok(Ok(output)) => listing::say(
                &this,
                &format!(
                    "Couldn't eject: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                None,
            ),
            _ => listing::say(&this, "Couldn't eject: umount didn't run", None),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_failures_are_not_reported_as_one() {
        assert_eq!(
            failure(Some("org.freedesktop.UDisks2.Error.AlreadyMounted")),
            Failure::AlreadyMounted
        );
        assert_eq!(
            failure(Some("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed")),
            Failure::Dismissed
        );
        // Not being authorised is reported; only closing the dialog is quiet.
        assert_eq!(
            failure(Some("org.freedesktop.UDisks2.Error.NotAuthorized")),
            Failure::Other
        );
        assert_eq!(failure(None), Failure::Other);
    }

    #[test]
    fn only_signals_that_change_the_list_are_followed() {
        assert!(relevant("InterfacesAdded", None));
        assert!(relevant("InterfacesRemoved", None));
        assert!(relevant("PropertiesChanged", Some(FILESYSTEM)));
        assert!(relevant("PropertiesChanged", Some(DRIVE)));
        // A temperature or a job's progress doesn't redraw the sidebar.
        assert!(!relevant(
            "PropertiesChanged",
            Some("org.freedesktop.UDisks2.Drive.Ata")
        ));
        assert!(!relevant("PropertiesChanged", None));
        assert!(!relevant("Changed", None));
    }
}

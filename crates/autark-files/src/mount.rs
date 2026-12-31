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

use gtk::prelude::*;
use gtk::{gio, glib};
use zbus::export::futures_core::Stream;
use zbus::{OwnedVariant, Variant};

use crate::App;
use crate::drives::{self, Release, Then};
use crate::menus::Ctx;
use crate::nav::{self, Location};
use crate::window::Window;
use crate::{drive_page, listing, progress, sidebar};

pub const ACTIONS: &[&str] = &["mount", "eject"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

/// Where letting go of a drive has got to (F-18). The drive's page shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ejecting,
    /// Unmounted, and powered off or ejected where the drive can be: it can be pulled out.
    Ejected,
    /// It didn't go, and why.
    Stuck(String),
    /// Unmounted, but not to be pulled out yet: windows leave it, and there is no more to say.
    Left,
}

/// A drive being let go of, or what that came to.
#[derive(Clone, Debug)]
pub struct Letting {
    pub name: String,
    /// Where it was mounted.
    pub path: PathBuf,
    /// Its block device, or its path for a mount only `umount` knows: what its page is asked for by.
    pub object: String,
    /// The drive it sits on, where UDisks2 told.
    drive: Option<String>,
    pub state: State,
    /// The volume is unmounted: its folder is gone.
    pub unmounted: bool,
    /// Where Try again carries on once the volume is unmounted.
    rest: Option<Release>,
    /// It has been missing from what UDisks2 lists.
    gone: bool,
}

thread_local! {
    static STARTED: Cell<bool> = const { Cell::new(false) };
    static LETTING: RefCell<Vec<Letting>> = const { RefCell::new(Vec::new()) };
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

fn letting(wanted: impl Fn(&Letting) -> bool) -> Option<Letting> {
    LETTING.with_borrow(|all| all.iter().find(|letting| wanted(letting)).cloned())
}

/// The letting go of what was mounted at `path`.
pub fn letting_at(path: &Path) -> Option<Letting> {
    letting(|letting| letting.path == path)
}

/// The letting go of what was mounted at `path` or above it.
pub fn letting_over(path: &Path) -> Option<Letting> {
    letting(|letting| path.starts_with(&letting.path))
}

pub fn letting_of(object: &str) -> Option<Letting> {
    letting(|letting| letting.object == object)
}

fn note(letting: Letting) {
    LETTING.with_borrow_mut(|all| {
        all.retain(|other| other.object != letting.object && other.path != letting.path);
        all.push(letting);
    });
}

fn forget(object: &str) {
    LETTING.with_borrow_mut(|all| all.retain(|letting| letting.object != object));
}

/// Drops what `snapshot` shows to be over: a drive plugged in or mounted again, unmounted by someone else before
/// it had been, in use again elsewhere on it, or pulled out before it had gone.
fn outlived(snapshot: &drives::Snapshot) {
    LETTING.with_borrow_mut(|all| {
        all.retain_mut(|letting| {
            if letting.state == State::Ejecting || !letting.object.starts_with(ROOT) {
                return true;
            }
            // In use outside the media folders, the drive is not listed at all: nothing said of it holds any more.
            if let Some(drive) = &letting.drive
                && snapshot.left_out.contains(drive)
            {
                return false;
            }
            match snapshot.volumes.iter().find(|v| v.object == letting.object) {
                None => {
                    letting.gone = true;
                    letting.state == State::Ejected
                }
                // Without a power-off it stays listed, unmounted; once mounted, or back after being gone, it is new.
                // It isn't safe to unplug any more once something else on the drive is mounted.
                Some(volume) if letting.unmounted => {
                    let in_use = snapshot
                        .drives
                        .get(&volume.drive)
                        .is_some_and(|drive| !drive.mounted.is_empty());
                    !letting.gone
                        && volume.mount.is_none()
                        && !(letting.state == State::Ejected && in_use)
                }
                // Never unmounted: it didn't go for as long as it is still mounted where it was.
                Some(volume) => volume.mount.as_deref() == Some(letting.path.as_path()),
            }
        });
    });
}

/// The name of the volume at `object`, which may have been powered off since.
pub fn volume_name(object: &str) -> String {
    drives::snapshot()
        .volumes
        .into_iter()
        .find(|volume| volume.object == object)
        .map(|volume| volume.name)
        .or_else(|| letting_of(object).map(|letting| letting.name))
        .unwrap_or_else(|| "Drive".to_owned())
}

/// Tests stay off the system bus: what UDisks2 says is theirs to set.
#[cfg(test)]
pub fn offline() {
    STARTED.set(true);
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

/// Takes in what UDisks2 says now and has every window show it, when it changed.
fn apply(app: &App, snapshot: drives::Snapshot) {
    outlived(&snapshot);
    if drives::set_snapshot(snapshot) {
        redraw(app);
    }
}

fn redraw(app: &App) {
    app.each_window(sidebar::refresh);
    app.each_window(drive_page::changed);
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
        let name = volume_name(&object);
        let Some(connection) = CONNECTION.with(|slot| slot.borrow().clone()) else {
            listing::say(&this, "Can't mount: the disks service isn't running", None);
            return;
        };
        let reply = call(&connection, &object, FILESYSTEM, "Mount", &no_options()).await;
        let Some(this) = me.upgrade() else { return };
        match reply.and_then(|message| message.body().deserialize::<String>()) {
            Ok(path) => {
                forget(&object);
                nav::go(&this, Location::Folder(PathBuf::from(path)), true);
            }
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
                        None => mount_failed(&this, &object, &name, &reason(&error)),
                    }
                }
                Failure::Other => mount_failed(&this, &object, &name, &reason(&error)),
            },
        }
    });
}

/// A mount that failed or was refused: the drive's page, where Mount can be pressed again, and why.
fn mount_failed(win: &Window, object: &str, name: &str, why: &str) {
    forget(object);
    // A window that picks a file has no drive pages.
    if !win.mode.picks() {
        nav::go(win, Location::Volume(object.to_owned()), true);
    }
    listing::say(win, &format!("Couldn't mount “{name}”: {why}"), None);
}

/// Why something was refused: the error's D-Bus name, when the service answered with one, and its own words.
#[derive(Clone, Debug, PartialEq)]
struct Refusal {
    name: Option<String>,
    said: String,
}

const BUSY: &str = "org.freedesktop.UDisks2.Error.DeviceBusy";

impl Refusal {
    fn new(said: &str) -> Self {
        Self {
            name: None,
            said: said.to_owned(),
        }
    }

    fn dismissed(&self) -> bool {
        failure(self.name.as_deref()) == Failure::Dismissed
    }

    /// For the drive's page.
    fn why(&self) -> String {
        if self.name.as_deref() == Some(BUSY) {
            "Target is busy: a file on it is still open.".to_owned()
        } else {
            self.said.clone()
        }
    }

    /// For the status bar.
    fn short(&self) -> &str {
        if self.name.as_deref() == Some(BUSY) {
            "target is busy"
        } else {
            &self.said
        }
    }
}

/// What letting go asks of the disks service, so that a test can stand in for it.
trait Disks {
    async fn ask(&self, object: &str, interface: &str, method: &str) -> Result<(), Refusal>;
    /// What UDisks2 says is mounted now; `None` when it doesn't answer.
    async fn look(&self) -> Option<drives::Snapshot>;
}

impl Disks for zbus::Connection {
    async fn ask(&self, object: &str, interface: &str, method: &str) -> Result<(), Refusal> {
        // Never an option: no forced and no lazy unmount.
        call(self, object, interface, method, &no_options())
            .await
            .map(drop)
            .map_err(|error| Refusal {
                name: name_of(&error).map(str::to_owned),
                said: reason(&error),
            })
    }

    async fn look(&self) -> Option<drives::Snapshot> {
        fetch(self).await.ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Unmount,
    Lock,
    PowerOff,
}

/// How letting go ended.
#[derive(Debug, PartialEq)]
enum End {
    /// Unmounted, and powered off or ejected where the drive can be.
    Safe,
    /// Unmounted, but the drive is still in use, or the user closed the dialog before it was powered off.
    Unmounted,
    /// The user closed the dialog before anything happened.
    Dismissed,
    /// Refused at `step`. `rest` is what is left to do, once the volume is unmounted.
    Stuck {
        step: Step,
        rest: Option<Release>,
        refusal: Refusal,
    },
}

/// Unmounts (unless `unmounted` already), locks what was unlocked, and powers the drive off or ejects it.
async fn let_go(
    disks: &impl Disks,
    mut release: Release,
    unmounted: bool,
) -> (End, Option<drives::Snapshot>) {
    if !unmounted && let Err(refusal) = disks.ask(&release.unmount, FILESYSTEM, "Unmount").await {
        let end = if refusal.dismissed() {
            End::Dismissed
        } else {
            End::Stuck {
                step: Step::Unmount,
                rest: None,
                refusal,
            }
        };
        return (end, None);
    }
    // An unlocked encrypted volume is locked again: a drive with it still open won't power off.
    if let Some(lock) = &release.lock {
        if let Err(refusal) = disks.ask(lock, ENCRYPTED, "Lock").await {
            let end = End::Stuck {
                step: Step::Lock,
                rest: Some(release),
                refusal,
            };
            return (end, disks.look().await);
        }
        release.lock = None;
    }
    // What is mounted may have changed since the release was worked out: writing out a big copy takes a while.
    let seen = disks.look().await;
    let release = drives::after_unmount(seen.as_ref(), release);
    let Some((drive, then)) = &release.then else {
        let end = if release.last {
            End::Safe
        } else {
            End::Unmounted
        };
        return (end, seen);
    };
    let method = match then {
        Then::PowerOff => "PowerOff",
        Then::Eject => "Eject",
    };
    let end = match disks.ask(drive, DRIVE, method).await {
        Ok(()) => End::Safe,
        // It is unmounted, so the folder is gone either way.
        Err(refusal) if refusal.dismissed() => End::Unmounted,
        Err(refusal) => End::Stuck {
            step: Step::PowerOff,
            rest: Some(release),
            refusal,
        },
    };
    (end, seen)
}

/// Lets go through `disks`, then shows and says what that came to. What was seen on the way is taken in first:
/// the signals are waited for a moment, and windows leave by what is mounted now.
async fn carry_out(
    disks: &impl Disks,
    app: &App,
    me: Weak<Window>,
    letting: Letting,
    release: Release,
) {
    let (end, seen) = let_go(disks, release, letting.unmounted).await;
    if let Some(seen) = seen {
        apply(app, seen);
    }
    finish(app, me.upgrade().as_deref(), letting, end);
}

fn eject(win: &Window, path: &str) {
    let path = PathBuf::from(path);
    let drive = drives::removable_at(&path);
    match letting_at(&path) {
        Some(before) if before.state == State::Ejecting => return,
        // Unmounted already: carry on from where it stuck, unless it has been mounted since.
        Some(before) if drive.is_none() => {
            match before.rest.clone() {
                Some(release) => start_letting(win, before, Some(release)),
                // Unmounted elsewhere: there is nothing to carry on with.
                None => {
                    forget(&before.object);
                    redraw(&win.app);
                }
            }
            return;
        }
        _ => {}
    }
    // The system disk, and anything else that isn't a removable drive, is never let go of.
    let Some(drive) = drive else { return };
    let release = drives::release(&drives::snapshot(), &path);
    let letting = Letting {
        name: release
            .as_ref()
            .map_or(drive.name, |release| release.name.clone()),
        object: release.as_ref().map_or_else(
            || path.to_string_lossy().into_owned(),
            |release| release.unmount.clone(),
        ),
        drive: release.as_ref().map(|release| release.drive.clone()),
        path,
        state: State::Ejecting,
        unmounted: false,
        rest: None,
        gone: false,
    };
    // UDisks2 only refuses while a file is open, and between two files of a copy none is.
    if progress::busy_under(&letting.path) {
        let end = End::Stuck {
            step: Step::Unmount,
            rest: None,
            refusal: Refusal::new("A copy or move is still using it."),
        };
        finish(&win.app, Some(win), letting, end);
        return;
    }
    start_letting(win, letting, release);
}

/// Says it has begun, and does it: through UDisks2 with a `release`, else with `umount`.
fn start_letting(win: &Window, mut letting: Letting, release: Option<Release>) {
    letting.state = State::Ejecting;
    note(letting.clone());
    redraw(&win.app);
    // Unmounting writes out what is still cached, which can take a while after a big copy.
    listing::say_while(
        win,
        &format!("Ejecting “{}”, don’t unplug it yet…", letting.name),
    );
    let (me, app) = (win.me.clone(), win.app.clone());
    // Files stays running until it is over, so that the drive is powered off with the window closed.
    let held = win.window.application().map(|app| app.hold());
    glib::spawn_future_local(async move {
        let _held = held;
        let end = match release {
            None => umount(umount_command(&letting.path)).await,
            Some(release) => match CONNECTION.with(|slot| slot.borrow().clone()) {
                Some(connection) => {
                    carry_out(&connection, &app, me, letting, release).await;
                    return;
                }
                None => End::Stuck {
                    step: if letting.unmounted {
                        Step::PowerOff
                    } else {
                        Step::Unmount
                    },
                    rest: letting.rest.clone(),
                    refusal: Refusal::new("The disks service isn't running."),
                },
            },
        };
        finish(&app, me.upgrade().as_deref(), letting, end);
    });
}

/// Keeps what letting go came to, shows it in every window, and says it in the one it was asked in.
fn finish(app: &App, win: Option<&Window>, mut letting: Letting, end: End) {
    let name = letting.name.clone();
    let message = match end {
        End::Safe => {
            letting.state = State::Ejected;
            letting.unmounted = true;
            letting.rest = None;
            Some("Ejected; it’s safe to unplug".to_owned())
        }
        End::Unmounted => {
            letting.state = State::Left;
            letting.unmounted = true;
            letting.rest = None;
            Some(format!("Unmounted “{name}”"))
        }
        End::Dismissed => None,
        End::Stuck {
            step,
            rest,
            refusal,
        } => {
            letting.state = State::Stuck(refusal.why());
            letting.unmounted = rest.is_some();
            letting.rest = rest;
            let short = refusal.short();
            Some(match step {
                Step::Unmount => format!("Couldn’t eject “{name}”: {short}"),
                Step::Lock => format!("Unmounted “{name}”, but couldn’t lock it: {short}"),
                Step::PowerOff => {
                    format!("Unmounted “{name}”, but couldn’t power it off: {short}")
                }
            })
        }
    };
    let object = letting.object.clone();
    let left = letting.state == State::Left;
    if message.is_none() {
        forget(&object);
    } else {
        note(letting);
    }
    redraw(app);
    if left {
        forget(&object);
    }
    let Some(win) = win else { return };
    match message {
        Some(message) => listing::say(win, &message, None),
        None => listing::show_counts(win),
    }
}

/// `umount` for `path`, with no option: not forced, not lazy.
fn umount_command(path: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("umount");
    command.arg(path);
    command
}

/// Eject for a mount UDisks2 doesn't know (or without UDisks2): `umount`.
async fn umount(mut command: std::process::Command) -> End {
    let refused = |refusal| End::Stuck {
        step: Step::Unmount,
        rest: None,
        refusal,
    };
    match gio::spawn_blocking(move || command.output()).await {
        // What else the drive holds is only UDisks2's to know, so it is never said to be safe.
        Ok(Ok(output)) if output.status.success() => End::Unmounted,
        Ok(Ok(output)) => {
            let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            refused(Refusal {
                name: said.contains("busy").then(|| BUSY.to_owned()),
                said,
            })
        }
        _ => refused(Refusal::new("umount didn't run.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::testing::{button, spin, window, words};
    use crate::progress::{Job, Outcome, Trip};

    /// A disks service that does nothing but remember what was asked, and refuses what it is told to.
    #[derive(Default)]
    struct Fake {
        asked: RefCell<Vec<&'static str>>,
        refuses: Option<(&'static str, Option<&'static str>)>,
        /// What holds a mount on the drive, and what gets mounted while Unmount is still writing out.
        mounted: RefCell<Vec<&'static str>>,
        arrives: Option<&'static str>,
        /// UDisks2 leaves the drive out, or doesn't answer at all.
        unlisted: bool,
        silent: bool,
    }

    impl Fake {
        fn refusing(method: &'static str, error: &'static str) -> Self {
            Self {
                refuses: Some((method, Some(error))),
                ..Self::default()
            }
        }
    }

    impl Disks for Fake {
        async fn ask(&self, _: &str, _: &str, method: &str) -> Result<(), Refusal> {
            let method = ["Unmount", "Lock", "PowerOff", "Eject"]
                .into_iter()
                .find(|known| *known == method)
                .unwrap();
            self.asked.borrow_mut().push(method);
            match self.refuses {
                Some((refused, name)) if refused == method => Err(Refusal {
                    name: name.map(str::to_owned),
                    said: "no".to_owned(),
                }),
                _ => {
                    if method == "Unmount" {
                        self.mounted.borrow_mut().extend(self.arrives);
                    }
                    Ok(())
                }
            }
        }

        async fn look(&self) -> Option<drives::Snapshot> {
            let mut snapshot = stick_at(None);
            if !self.unlisted {
                snapshot.drives.insert(
                    DRIVE_AT.to_owned(),
                    drives::DriveInfo {
                        ejectable: false,
                        can_power_off: true,
                        mounted: self
                            .mounted
                            .borrow()
                            .iter()
                            .map(|at| at.to_string())
                            .collect(),
                    },
                );
            }
            (!self.silent).then_some(snapshot)
        }
    }

    /// A drive with something on it that holds a mount.
    fn holding(object: &'static str) -> Fake {
        Fake {
            mounted: vec![object].into(),
            ..Fake::default()
        }
    }

    const STICK: &str = "/org/freedesktop/UDisks2/block_devices/autark_test";
    const DRIVE_AT: &str = "/org/freedesktop/UDisks2/drives/autark_test";
    const DISMISSED: &str = "org.freedesktop.UDisks2.Error.NotAuthorizedDismissed";

    fn stick_release() -> Release {
        Release {
            unmount: STICK.to_owned(),
            drive: DRIVE_AT.to_owned(),
            name: "STICK".to_owned(),
            then: Some((DRIVE_AT.to_owned(), Then::PowerOff)),
            lock: None,
            last: true,
        }
    }

    fn run(fake: &Fake, release: Release, unmounted: bool) -> End {
        glib::MainContext::new()
            .block_on(let_go(fake, release, unmounted))
            .0
    }

    #[test]
    fn a_drive_is_safe_only_once_it_is_unmounted_and_powered_off() {
        let fake = Fake::default();
        assert_eq!(run(&fake, stick_release(), false), End::Safe);
        assert_eq!(*fake.asked.borrow(), ["Unmount", "PowerOff"]);

        let fake = Fake::refusing("Unmount", BUSY);
        let end = run(&fake, stick_release(), false);
        assert!(matches!(
            end,
            End::Stuck {
                step: Step::Unmount,
                rest: None,
                ..
            }
        ));
        // A drive that didn't unmount is never powered off.
        assert_eq!(*fake.asked.borrow(), ["Unmount"]);

        let fake = Fake::refusing("PowerOff", "org.freedesktop.UDisks2.Error.Failed");
        let end = run(&fake, stick_release(), false);
        assert!(matches!(
            end,
            End::Stuck {
                step: Step::PowerOff,
                rest: Some(_),
                ..
            }
        ));

        let fake = Fake::refusing("PowerOff", DISMISSED);
        assert_eq!(run(&fake, stick_release(), false), End::Unmounted);
        let fake = Fake::refusing("Unmount", DISMISSED);
        assert_eq!(run(&fake, stick_release(), false), End::Dismissed);

        // Something else on the drive still mounted: unmounted, not safe.
        let release = Release {
            then: None,
            last: false,
            ..stick_release()
        };
        assert_eq!(run(&holding("/other"), release, false), End::Unmounted);
    }

    #[test]
    fn a_drive_with_anything_still_mounted_is_not_said_to_be_safe() {
        // Another partition, mounted while a slow Unmount was writing out; this volume, mounted at a second
        // place; a drive UDisks2 now leaves out (a partition of it is at /data); and no answer at all.
        let slow = Fake {
            arrives: Some("/other"),
            ..Fake::default()
        };
        let unlisted = Fake {
            unlisted: true,
            ..Fake::default()
        };
        let silent = Fake {
            silent: true,
            ..Fake::default()
        };
        for fake in [slow, holding(STICK), unlisted, silent] {
            assert_eq!(run(&fake, stick_release(), false), End::Unmounted);
            assert_eq!(*fake.asked.borrow(), ["Unmount"]);
        }
        // Try again, for a volume that is unmounted already.
        let fake = holding("/other");
        assert_eq!(run(&fake, stick_release(), true), End::Unmounted);
        assert!(fake.asked.borrow().is_empty());
    }

    #[test]
    fn a_drive_whose_other_volume_went_meanwhile_is_powered_off() {
        let release = Release {
            then: None,
            last: false,
            ..stick_release()
        };
        let fake = Fake::default();
        assert_eq!(run(&fake, release, false), End::Safe);
        assert_eq!(*fake.asked.borrow(), ["Unmount", "PowerOff"]);
    }

    #[test]
    fn umount_alone_never_says_a_drive_is_safe() {
        // What is left on the drive only UDisks2 knows: two partitions, one at /data, and it leaves the drive out.
        let done = std::process::Command::new("true");
        let end = glib::MainContext::new().block_on(umount(done));
        assert_eq!(end, End::Unmounted);
    }

    #[test]
    fn what_was_known_ends_when_the_drive_is_let_go_of_elsewhere_or_used_again() {
        let stuck = |rest| Letting {
            state: State::Stuck("no".to_owned()),
            unmounted: false,
            rest,
            ..ejected_record()
        };
        // Stuck at Unmount, then unmounted by someone else: there is nothing to try again.
        note(stuck(None));
        outlived(&stick_at(Some(Path::new("/run/media/test/STICK"))));
        assert!(letting_of(STICK).is_some());
        outlived(&stick_at(None));
        assert!(letting_of(STICK).is_none());

        // Stuck further on, it still has something to try.
        note(Letting {
            unmounted: true,
            ..stuck(Some(stick_release()))
        });
        outlived(&stick_at(None));
        assert!(letting_of(STICK).is_some());

        // Not safe to unplug once something else on the drive is mounted.
        note(ejected_record());
        let mut snapshot = stick_at(None);
        snapshot.drives.insert(
            DRIVE_AT.to_owned(),
            drives::DriveInfo {
                mounted: vec!["/other".to_owned()],
                can_power_off: false,
                ejectable: false,
            },
        );
        outlived(&snapshot);
        assert!(letting_of(STICK).is_none());
    }

    /// A stick mounted at ~/stick, a window in a folder on it and one elsewhere.
    fn two_windows() -> (Rc<Window>, Rc<Window>, PathBuf, Letting) {
        offline();
        let inside = window();
        let home = glib::home_dir();
        let stick = home.join("stick");
        std::fs::create_dir_all(stick.join("Photos")).unwrap();
        drives::set_snapshot(stick_at(Some(&stick)));
        nav::go(&inside, Location::Folder(stick.join("Photos")), true);
        let application = inside.window.application().unwrap();
        let outside = Window::new(&application, &inside.app, Location::Folder(home));
        outside.window.present();
        spin();
        let letting = Letting {
            path: stick.clone(),
            state: State::Ejecting,
            unmounted: false,
            ..ejected_record()
        };
        note(letting.clone());
        (inside, outside, stick, letting)
    }

    /// Lets go through `fake` from `win`, and lets the windows settle.
    fn carried_out(win: &Window, fake: &Fake, letting: Letting, release: Release) {
        glib::MainContext::default().block_on(carry_out(
            fake,
            &win.app,
            win.me.clone(),
            letting,
            release,
        ));
        spin();
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_drive_that_wouldnt_lock_takes_its_windows_to_its_page() {
        let (inside, outside, _, letting) = two_windows();
        let release = Release {
            lock: Some(DRIVE_AT.to_owned()),
            ..stick_release()
        };
        carried_out(&inside, &Fake::refusing("Lock", BUSY), letting, release);
        assert_eq!(
            *inside.location.borrow(),
            Location::Volume(STICK.to_owned())
        );
        assert_eq!(
            *outside.location.borrow(),
            Location::Folder(glib::home_dir())
        );
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn after_safe_windows_on_the_drive_show_its_page() {
        let (inside, outside, _, letting) = two_windows();
        carried_out(&inside, &Fake::default(), letting, stick_release());
        assert_eq!(
            *inside.location.borrow(),
            Location::Volume(STICK.to_owned())
        );
        assert_eq!(
            *outside.location.borrow(),
            Location::Folder(glib::home_dir())
        );
        let said = words(&inside.window);
        assert!(
            said.iter().any(|said| said == "It’s safe to unplug."),
            "{said:?}"
        );
        assert_eq!(inside.status.label(), "Ejected; it’s safe to unplug");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn after_unmounted_windows_on_the_drive_go_home() {
        let (inside, outside, _, letting) = two_windows();
        // What was known before still says it is mounted: UDisks2's signals are waited for a moment.
        carried_out(&inside, &holding("/other"), letting, stick_release());
        for win in [&inside, &outside] {
            assert_eq!(*win.location.borrow(), Location::Folder(glib::home_dir()));
        }
        assert!(letting_of(STICK).is_none());
        let said = words(&inside.window);
        assert!(!said.iter().any(|said| said.contains("safe")), "{said:?}");
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_drive_mounted_again_keeps_and_takes_back_its_windows() {
        let (inside, outside, stick, letting) = two_windows();
        // Mounted again at that path by the time it is over: the window stays where it is.
        finish(&inside.app, Some(&inside), letting.clone(), End::Safe);
        spin();
        assert_eq!(
            *inside.location.borrow(),
            Location::Folder(stick.join("Photos"))
        );
        // Mounted again after its page has been shown: there it is.
        note(letting.clone());
        drives::set_snapshot(stick_at(None));
        finish(&inside.app, Some(&inside), letting, End::Safe);
        spin();
        assert_eq!(
            *inside.location.borrow(),
            Location::Volume(STICK.to_owned())
        );
        apply(&inside.app, stick_at(Some(&stick)));
        spin();
        assert!(letting_of(STICK).is_none());
        assert_eq!(*inside.location.borrow(), Location::Folder(stick));
        assert_eq!(
            *outside.location.borrow(),
            Location::Folder(glib::home_dir())
        );
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn try_again_for_a_volume_unmounted_elsewhere_forgets_it() {
        offline();
        let win = window();
        let stick = glib::home_dir().join("stick");
        note(Letting {
            path: stick.clone(),
            object: stick.to_string_lossy().into_owned(),
            state: State::Stuck("Target is busy.".to_owned()),
            unmounted: false,
            ..ejected_record()
        });
        eject(&win, stick.to_str().unwrap());
        assert!(letting_at(&stick).is_none());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_copy_through_a_link_to_the_drive_is_a_copy_on_it() {
        offline();
        let win = window();
        let home = glib::home_dir();
        let stick = home.join("stick");
        std::fs::create_dir_all(stick.join("Photos")).unwrap();
        std::fs::write(stick.join("Photos/a.jpg"), "a").unwrap();
        std::fs::write(home.join("notes.txt"), "x").unwrap();
        let link = home.join("photos");
        std::os::unix::fs::symlink(stick.join("Photos"), &link).unwrap();
        std::os::unix::fs::symlink(home.join("notes.txt"), stick.join("out")).unwrap();
        for (source, into) in [
            (home.join("notes.txt"), link.clone()),
            (link.join("a.jpg"), home.clone()),
            // A link on the drive is on the drive, wherever it points.
            (stick.join("out"), home.clone()),
            // What an Undo puts back is not there yet.
            (link.join("gone.jpg"), home.clone()),
        ] {
            let trip = Trip {
                sources: vec![source],
                into,
            };
            let job = Job::start(&win, "Copying", Some(&trip));
            assert!(progress::busy_under(&stick), "{trip:?}");
            job.end(Outcome::Gone);
        }
    }

    #[test]
    fn try_again_carries_on_where_it_stuck() {
        let release = Release {
            lock: Some(DRIVE_AT.to_owned()),
            ..stick_release()
        };
        let fake = Fake::refusing("Lock", BUSY);
        let end = run(&fake, release.clone(), false);
        assert!(matches!(
            end,
            End::Stuck {
                step: Step::Lock,
                ..
            }
        ));
        assert_eq!(*fake.asked.borrow(), ["Unmount", "Lock"]);
        let fake = Fake::default();
        assert_eq!(run(&fake, release, true), End::Safe);
        assert_eq!(*fake.asked.borrow(), ["Lock", "PowerOff"]);
    }

    #[test]
    fn the_reason_is_in_plain_words() {
        let busy = Refusal {
            name: Some(BUSY.to_owned()),
            said: "umount: target is busy.".to_owned(),
        };
        assert_eq!(busy.why(), "Target is busy: a file on it is still open.");
        assert_eq!(busy.short(), "target is busy");
        let other = Refusal::new("the drive wouldn't power off");
        assert_eq!(other.why(), "the drive wouldn't power off");
        assert_eq!(other.short(), "the drive wouldn't power off");
    }

    #[test]
    fn an_unmount_is_never_forced_or_lazy() {
        let command = umount_command(Path::new("/mnt/stick"));
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["/mnt/stick"]);
        assert!(no_options().0.is_empty());
    }

    fn stick_at(path: Option<&Path>) -> drives::Snapshot {
        drives::Snapshot {
            volumes: vec![drives::Volume {
                object: STICK.to_owned(),
                name: "STICK".to_owned(),
                mount: path.map(Path::to_path_buf),
                drive: DRIVE_AT.to_owned(),
                ..drives::Volume::default()
            }],
            ..drives::Snapshot::default()
        }
    }

    fn ejected_record() -> Letting {
        Letting {
            name: "STICK".to_owned(),
            path: PathBuf::from("/run/media/test/STICK"),
            object: STICK.to_owned(),
            drive: Some(DRIVE_AT.to_owned()),
            state: State::Ejected,
            unmounted: true,
            rest: None,
            gone: false,
        }
    }

    /// S4: with another partition mounted at /data the drive is left out of what is listed, and it is in use.
    #[test]
    fn safe_to_unplug_ends_when_the_drive_is_in_use_outside_the_media_folders() {
        note(ejected_record());
        outlived(&drives::Snapshot {
            left_out: vec![DRIVE_AT.to_owned()],
            ..drives::Snapshot::default()
        });
        assert!(letting_of(STICK).is_none());
    }

    #[test]
    fn what_is_known_of_an_ejected_drive_ends_when_it_is_back() {
        note(ejected_record());
        // Without a power-off it stays listed, unmounted.
        outlived(&stick_at(None));
        assert!(letting_of(STICK).is_some());
        outlived(&drives::Snapshot::default());
        assert_eq!(volume_name(STICK), "STICK");
        outlived(&stick_at(None));
        assert!(letting_of(STICK).is_none());

        note(ejected_record());
        outlived(&stick_at(Some(Path::new("/run/media/test/STICK"))));
        assert!(letting_of(STICK).is_none());

        // Pulled out while it was stuck: nothing left to try again.
        note(Letting {
            state: State::Stuck("no".to_owned()),
            rest: Some(stick_release()),
            ..ejected_record()
        });
        outlived(&drives::Snapshot::default());
        assert!(letting_of(STICK).is_none());
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn an_eject_during_a_copy_to_the_drive_is_refused_and_says_so() {
        offline();
        let win = window();
        let stick = glib::home_dir().join("stick");
        std::fs::create_dir_all(&stick).unwrap();
        drives::set_snapshot(stick_at(Some(&stick)));
        let job = Job::start(
            &win,
            "Copying",
            Some(&Trip {
                sources: vec![glib::home_dir().join("notes.txt")],
                into: stick.join("Photos"),
            }),
        );
        assert!(progress::busy_under(&stick));
        eject(&win, stick.to_str().unwrap());
        assert_eq!(
            win.status.label(),
            "Couldn’t eject “STICK”: A copy or move is still using it."
        );
        assert_eq!(
            letting_at(&stick).unwrap().state,
            State::Stuck("A copy or move is still using it.".to_owned())
        );
        job.end(Outcome::Gone);
        assert!(!progress::busy_under(&stick));
        // Then it goes ahead: with no disks service here, it gets as far as saying so.
        eject(&win, stick.to_str().unwrap());
        spin();
        assert_eq!(
            letting_at(&stick).unwrap().state,
            State::Stuck("The disks service isn't running.".to_owned())
        );
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn what_is_not_a_removable_drive_is_never_let_go_of() {
        offline();
        let win = window();
        let before = win.status.label();
        for path in [PathBuf::from("/"), glib::home_dir()] {
            eject(&win, path.to_str().unwrap());
            assert!(letting_at(&path).is_none());
        }
        assert_eq!(win.status.label(), before);
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_mount_that_fails_opens_the_drives_page() {
        offline();
        let win = window();
        drives::set_snapshot(stick_at(None));
        mount_failed(&win, STICK, "STICK", "Not authorized");
        spin();
        assert_eq!(*win.location.borrow(), Location::Volume(STICK.to_owned()));
        assert_eq!(win.status.label(), "Couldn't mount “STICK”: Not authorized");
        let said = words(&win.window);
        assert!(said.iter().any(|said| said == "Not mounted"), "{said:?}");
        assert_eq!(
            button(&win.window, "Mount").action_name().as_deref(),
            Some("win.mount")
        );
    }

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

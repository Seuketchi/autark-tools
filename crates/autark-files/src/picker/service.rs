//! The file chooser portal's backend: `org.freedesktop.impl.portal.FileChooser` on the session bus. An app asks
//! xdg-desktop-portal (the frontend), which asks here, waits for the answer and passes it on.
//!
//! The calls come in on zbus's own threads and go through a channel to the main loop, where the windows are. `serve`
//! is the bus's half, which knows no GTK; `run` is the program (`autark-files-picker`).
//!
//! The frontend starts its backends as it starts itself, and waits for their names. GTK, for its part, asks the
//! frontend for the desktop's settings as it starts. So here the name is taken before GTK is touched, and GTK is told
//! to leave portals alone: otherwise the two would wait for each other, and hold up the login.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gtk::prelude::*;
use gtk::{gio, glib};
use zbus::fdo::RequestNameFlags;
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::{Connection, OwnedObjectPath, connection};

use super::parent;
use super::proto::{Answer, OpenFile, Options, Response, SaveFile, SaveFiles};
use super::ui::{self, Request};
use crate::App;

pub const NAME: &str = "org.freedesktop.impl.portal.desktop.autark";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// A call waiting for its answer.
#[derive(Debug)]
pub struct Call {
    /// What the app wants.
    pub request: Request,
    pub title: String,
    /// The window asked from, for `parent::attach`; empty for none.
    pub parent: String,
    reply: Sender<(Response, Answer)>,
}

impl Call {
    /// Answers the call: with the files chosen, or `None` for a no. Only the first answer counts, and one to a call that
    /// is over already goes nowhere.
    pub fn answer(&self, answer: Option<Answer>) {
        let _ = self.reply.try_send(match answer {
            Some(answer) => (Response::Success, answer),
            None => (Response::Cancelled, Answer::default()),
        });
    }

    /// Ends the call without the user having had a say.
    pub fn refuse(&self) {
        let _ = self.reply.try_send((Response::Other, Answer::default()));
    }

    /// Whether the call is over already.
    pub fn is_over(&self) -> bool {
        self.reply.is_closed()
    }

    /// Done once the call is over: answered, or closed by the frontend. The window has no use after that.
    pub fn over(&self) -> impl Future<Output = ()> + use<> {
        let reply = self.reply.clone();
        async move { reply.closed().await }
    }
}

/// One let go of unanswered would leave the app waiting for ever.
impl Drop for Call {
    fn drop(&mut self) {
        self.refuse();
    }
}

/// `org.freedesktop.impl.portal.Request`, at the handle of a call while it runs.
struct Handle {
    /// Who made the call: nobody else may close it.
    caller: Option<OwnedUniqueName>,
    reply: Sender<(Response, Answer)>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Handle {
    /// The app doesn't want the answer any more: the call ends, and its window with it.
    fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if caller(&header) != self.caller {
            return Err(zbus::fdo::Error::AccessDenied(
                "only the caller may close its request".to_owned(),
            ));
        }
        let _ = self.reply.try_send((Response::Other, Answer::default()));
        Ok(())
    }
}

fn caller(header: &Header<'_>) -> Option<OwnedUniqueName> {
    header.sender().map(|name| name.to_owned().into())
}

struct FileChooser {
    calls: Sender<Call>,
}

impl FileChooser {
    /// Has `ask` put to the user, and waits for the answer.
    async fn ask(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        handle: OwnedObjectPath,
        request: Option<Request>,
        title: String,
        parent: String,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let Some(request) = request else {
            return Ok((Response::Other as u32, Options::new()));
        };
        let (reply, answer) = async_channel::bounded(1);
        let closer = Handle {
            caller: caller(header),
            reply: reply.clone(),
        };
        let server = connection.object_server();
        if server.at(&handle, closer).await?.is_some() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "{handle} is in use by another request"
            )));
        }
        let asked = self
            .calls
            .send(Call {
                request,
                title,
                parent,
                reply,
            })
            .await;
        let ended = match asked {
            Ok(()) => answer.recv().await.ok(),
            // The main loop is gone.
            Err(_) => None,
        };
        server.remove::<Handle, _>(&handle).await?;
        Ok(reply_of(ended))
    }
}

/// What the frontend is told.
fn reply_of(ended: Option<(Response, Answer)>) -> (u32, Options) {
    let (response, answer) = ended.unwrap_or((Response::Other, Answer::default()));
    if response != Response::Success {
        return (response as u32, Options::new());
    }
    match answer.results() {
        Some(results) => (response as u32, results),
        None => (Response::Other as u32, Options::new()),
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[allow(clippy::too_many_arguments, reason = "the portal's own signature")]
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let request = Some(Request::Open(OpenFile::parse(&options)));
        self.ask(connection, &header, handle, request, title, parent_window)
            .await
    }

    #[allow(clippy::too_many_arguments, reason = "the portal's own signature")]
    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let request = Some(Request::Save(SaveFile::parse(&options)));
        self.ask(connection, &header, handle, request, title, parent_window)
            .await
    }

    #[allow(clippy::too_many_arguments, reason = "the portal's own signature")]
    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        parent_window: String,
        title: String,
        options: Options,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let request = SaveFiles::parse(&options).map(Request::SaveFiles);
        self.ask(connection, &header, handle, request, title, parent_window)
            .await
    }
}

/// Serves the portal on the bus `builder` connects to, and takes its name. Each call comes out of the receiver as a
/// `Call`; any number may wait at once.
pub async fn serve(builder: connection::Builder<'_>) -> zbus::Result<(Connection, Receiver<Call>)> {
    let (calls, received) = async_channel::unbounded();
    let connection = builder
        .serve_at(PATH, FileChooser { calls })
        .name(NAME)
        // Nobody else gets to answer for the files an app is given.
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await?;
    Ok((connection, received))
}

/// How long the program stays with nothing asked of it: long enough for the next dialog of the app in use to open at
/// once.
pub const IDLE: Duration = Duration::from_secs(60);

/// How long, after giving the name up, a call the bus had passed on before that has to come through.
const GRACE: Duration = Duration::from_millis(500);

const SIGTERM: i32 = 15;

/// Runs the program until nothing has been asked for `idle`. The bus starts it again for the next call.
pub fn run(idle: Duration) -> glib::ExitCode {
    // Both before anything of GTK: see the top of this file.
    gtk::disable_portals();
    let (connection, calls) = match zbus::block_on(serve(connection::Builder::session())) {
        Ok(served) => served,
        Err(err) => {
            eprintln!("files-picker: can't serve {NAME}: {err}");
            return glib::ExitCode::FAILURE;
        }
    };
    let app = gtk::Application::builder()
        .application_id("org.autark.FilePicker")
        // The portal's name is the one that counts; this one only names the windows.
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(super::start);
    app.connect_activate(move |app| {
        let (app, connection, calls) = (app.clone(), connection.clone(), calls.clone());
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            answer_all(&app, &connection, &calls, idle).await;
            app.quit();
        });
    });
    app.run_with_args::<&str>(&[])
}

/// The dialogs that are up.
struct Open {
    count: Cell<u32>,
    /// When the last one ended, or the program began.
    since: Cell<Instant>,
}

impl Open {
    /// How long until nothing has been asked for `idle`; `None` when that is so now.
    fn left(&self, idle: Duration) -> Option<Duration> {
        if self.count.get() > 0 {
            return Some(idle);
        }
        idle.checked_sub(self.since.get().elapsed())
            .filter(|left| !left.is_zero())
    }
}

/// Opens a dialog for each call, until there has been none for `idle` since the last one ended.
async fn answer_all(
    app: &gtk::Application,
    connection: &Connection,
    calls: &Receiver<Call>,
    idle: Duration,
) {
    let shared = App::for_picking();
    let open = Rc::new(Open {
        count: Cell::new(0),
        since: Cell::new(Instant::now()),
    });
    loop {
        if let Some(left) = open.left(idle) {
            if let Ok(call) = glib::future_with_timeout(left, calls.recv()).await {
                let Ok(call) = call else { return };
                show(app, &shared, call, &open);
            }
            continue;
        }
        // The name goes first: a call made from now on starts a new process instead of being lost with this one.
        // systemd takes a `Type=dbus` service that let go of its name for one that is over, and ends it: not before
        // the calls that are here already have been looked at.
        let hold = glib_unix::unix_signal_add_local(SIGTERM, || glib::ControlFlow::Continue);
        if let Err(err) = connection.release_name(NAME).await {
            eprintln!("files-picker: giving {NAME} up: {err}");
        }
        match glib::future_with_timeout(GRACE, calls.recv()).await {
            Ok(Ok(call)) => {
                // Answered all the same. If the name has gone to a new process meanwhile, that one takes the rest.
                let _ = connection
                    .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
                    .await;
                show(app, &shared, call, &open);
                hold.remove();
            }
            _ => return,
        }
    }
}

/// Puts one call to the user.
fn show(app: &gtk::Application, shared: &Rc<App>, call: Call, open: &Rc<Open>) {
    // Closed while it waited for GTK, or for the dialog before it.
    if call.is_over() {
        return;
    }
    let modal = call.request.common().modal;
    let (title, request, over) = (call.title.clone(), call.request.clone(), call.over());
    let parent = call.parent.clone();
    open.count.set(open.count.get() + 1);
    let ended = open.clone();
    let window = ui::ask(app, shared, &title, request, move |answer| {
        ended.count.set(ended.count.get() - 1);
        ended.since.set(Instant::now());
        call.answer(answer);
    })
    .window
    .clone();
    // A group of its own, so that a modal dialog doesn't take the clicks of another app's.
    gtk::WindowGroup::new().add_window(&window);
    if parent::attach(window.upcast_ref(), &parent) {
        window.set_modal(modal);
    }
    window.present();
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        over.await;
        if let Some(window) = window.upgrade() {
            window.close();
        }
    });
}

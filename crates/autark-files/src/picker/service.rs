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
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gtk::prelude::*;
use gtk::{gio, glib};
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::{Connection, OwnedObjectPath, connection};

use super::proto::{Answer, OpenFile, Options, Response, SaveFile, SaveFiles};
use super::{Pick, parent};
use crate::App;

pub const NAME: &str = "org.freedesktop.impl.portal.desktop.autark";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// What an app wants.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ask {
    Open(OpenFile),
    Save(SaveFile),
    SaveMany(SaveFiles),
}

/// A call waiting for its answer.
#[derive(Debug)]
pub struct Request {
    pub ask: Ask,
    pub title: String,
    /// The window asked from, for `parent::attach`; empty for none.
    pub parent: String,
    reply: Sender<(Response, Answer)>,
}

impl Request {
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

    /// Done once the call is over: answered, or closed by the frontend. The window has no use after that.
    pub fn over(&self) -> impl Future<Output = ()> + use<> {
        let reply = self.reply.clone();
        async move { reply.closed().await }
    }
}

/// One let go of unanswered would leave the app waiting for ever.
impl Drop for Request {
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
    requests: Sender<Request>,
}

impl FileChooser {
    /// Has `ask` put to the user, and waits for the answer.
    async fn ask(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        handle: OwnedObjectPath,
        ask: Option<Ask>,
        title: String,
        parent: String,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let Some(ask) = ask else {
            return Ok((Response::Other as u32, Options::new()));
        };
        let (reply, answer) = async_channel::bounded(1);
        let request = Handle {
            caller: caller(header),
            reply: reply.clone(),
        };
        let server = connection.object_server();
        if server.at(&handle, request).await?.is_some() {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "{handle} is in use by another request"
            )));
        }
        let asked = self
            .requests
            .send(Request {
                ask,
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
        let ask = Some(Ask::Open(OpenFile::parse(&options)));
        self.ask(connection, &header, handle, ask, title, parent_window)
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
        let ask = Some(Ask::Save(SaveFile::parse(&options)));
        self.ask(connection, &header, handle, ask, title, parent_window)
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
        let ask = SaveFiles::parse(&options).map(Ask::SaveMany);
        self.ask(connection, &header, handle, ask, title, parent_window)
            .await
    }
}

/// Serves the portal on the bus `builder` connects to, and takes its name. Each call comes out of the receiver as a
/// `Request`; any number may wait at once.
pub async fn serve(
    builder: connection::Builder<'_>,
) -> zbus::Result<(Connection, Receiver<Request>)> {
    let (requests, received) = async_channel::unbounded();
    let connection = builder
        .serve_at(PATH, FileChooser { requests })
        .name(NAME)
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

/// Runs the program until nothing has been asked for `idle`. The bus starts it again for the next call.
pub fn run(idle: Duration) -> glib::ExitCode {
    // Both before anything of GTK: see the top of this file.
    gtk::disable_portals();
    let (connection, requests) = match zbus::block_on(serve(connection::Builder::session())) {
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
        let (app, connection, requests) = (app.clone(), connection.clone(), requests.clone());
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            answer_all(&app, &connection, &requests, idle).await;
            app.quit();
        });
    });
    app.run_with_args::<&str>(&[])
}

/// Opens a window for each request, until there has been none for `idle`.
async fn answer_all(
    app: &gtk::Application,
    connection: &Connection,
    requests: &Receiver<Request>,
    idle: Duration,
) {
    let shared = App::for_picking();
    let open = Rc::new(Cell::new(0));
    loop {
        if let Ok(request) = glib::future_with_timeout(idle, requests.recv()).await {
            let Ok(request) = request else { return };
            show(app, &shared, request, &open);
            continue;
        }
        if open.get() > 0 {
            continue;
        }
        // The name goes first: a call made from now on starts a new process instead of being lost with this one.
        if let Err(err) = connection.release_name(NAME).await {
            eprintln!("files-picker: giving {NAME} up: {err}");
        }
        match glib::future_with_timeout(GRACE, requests.recv()).await {
            Ok(Ok(request)) => {
                // Answered all the same. If the name has gone to a new process meanwhile, that one takes the rest.
                let _ = connection.request_name(NAME).await;
                show(app, &shared, request, &open);
            }
            _ => return,
        }
    }
}

/// Puts one request to the user.
fn show(app: &gtk::Application, shared: &Rc<App>, request: Request, open: &Rc<Cell<u32>>) {
    let ask = match &request.ask {
        Ask::Open(ask) if !ask.directory => ask,
        // Saving and choosing folders wait for the window that can (FP-3).
        _ => return request.refuse(),
    };
    let (folder, modal) = (ask.common.folder.clone(), ask.common.modal);
    let (title, over) = (request.title.clone(), request.over());
    let parent = request.parent.clone();
    open.set(open.get() + 1);
    let count = open.clone();
    let pick = Pick::new(move |chosen| {
        count.set(count.get() - 1);
        request.answer(chosen.map(|paths| Answer {
            paths,
            writable: true,
            ..Answer::default()
        }));
    });
    let window = super::open(app, shared, folder, pick).window.clone();
    window.set_title(Some(&title));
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

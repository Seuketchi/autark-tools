//! `org.autark.Clipboard1` at `/org/autark/Clipboard`: the clipboard history for other programs (the Island's Clipboard
//! page, a script). It is served by the resident launcher, which owns the history.
//!
//! - `List() -> s`: the history as JSON (see `History::listing` for the fields).
//! - `Copy(s id)`: puts the entry on the clipboard, as it was copied.
//! - `Pin(s id, b pinned)`, `Delete(s id)`: change one entry.
//! - `Clear()`: deletes every entry that is not pinned.
//! - `Paused() -> b`, `SetPaused(b paused)`: whether new copies are left out of the history. It lasts past a restart.
//! - `Selection() -> (t number, b private)`: which copy is on the clipboard, counted since the launcher started, and
//!   whether it was made in a password manager's window. The history leaves such a copy out though it carries no mark;
//!   this is for a program that sees only the marks (clipsend). It fails when the clipboard is not watched.
//! - signal `Changed()`: the history changed (a copy, a pin, a delete, a pause); call `List` again.
//!
//! The history lives on the launcher's main thread, while zbus answers calls on a thread of its own. A call is
//! therefore handed to the main context as a [`Request`] that carries a [`Reply`], and the call waits for the answer.
//! Nothing here touches the history. The signal goes the other way: [`Notifier::changed`] emits it from the main
//! context. No timer is involved in either direction.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use gtk::glib;

pub const NAME: &str = "org.autark.Clipboard1";
pub const PATH: &str = "/org/autark/Clipboard";

/// The state a [`Reply`] and its answer share.
#[derive(Default)]
struct Slot {
    answer: Option<Result<String, String>>,
    waker: Option<Waker>,
    /// The sender was dropped without answering.
    dropped: bool,
}

/// Where the main thread puts the answer to a call: the reply text (`List`'s JSON, empty for the others) or why it
/// failed.
pub struct Reply(Arc<Mutex<Slot>>);

impl Reply {
    pub fn send(self, answer: Result<String, String>) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.answer = Some(answer);
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.dropped = true;
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
    }
}

/// What a call waits on.
struct Answer(Arc<Mutex<Slot>>);

impl Future for Answer {
    type Output = Result<String, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(answer) = slot.answer.take() {
            Poll::Ready(answer)
        } else if slot.dropped {
            Poll::Ready(Err("the launcher is closing".to_owned()))
        } else {
            slot.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn reply() -> (Reply, Answer) {
    let slot = Arc::new(Mutex::new(Slot::default()));
    (Reply(slot.clone()), Answer(slot))
}

/// A call, waiting for the main thread to answer it.
pub enum Request {
    List(Reply),
    Copy(String, Reply),
    Pin(String, bool, Reply),
    Delete(String, Reply),
    Clear(Reply),
    /// Answered `true` or `false`.
    Paused(Reply),
    SetPaused(bool, Reply),
    /// Answered with the selection's number, a space, and `true` or `false`.
    Selection(Reply),
}

/// What answers a [`Request`], on the main thread.
type Handler = Rc<dyn Fn(Request)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

struct Clipboard1;

impl Clipboard1 {
    async fn ask(&self, make: impl FnOnce(Reply) -> Request) -> zbus::fdo::Result<String> {
        let (reply, answer) = reply();
        let request = make(reply);
        glib::MainContext::default().invoke(move || {
            // With no handler the request is dropped, and with it the reply, which ends the call.
            if let Some(handler) = HANDLER.with_borrow(Clone::clone) {
                handler(request);
            }
        });
        answer.await.map_err(zbus::fdo::Error::Failed)
    }
}

#[zbus::interface(name = "org.autark.Clipboard1")]
impl Clipboard1 {
    async fn list(&self) -> zbus::fdo::Result<String> {
        self.ask(Request::List).await
    }

    async fn copy(&self, id: String) -> zbus::fdo::Result<()> {
        self.ask(|reply| Request::Copy(id, reply)).await.map(drop)
    }

    async fn pin(&self, id: String, pinned: bool) -> zbus::fdo::Result<()> {
        self.ask(|reply| Request::Pin(id, pinned, reply))
            .await
            .map(drop)
    }

    async fn delete(&self, id: String) -> zbus::fdo::Result<()> {
        self.ask(|reply| Request::Delete(id, reply)).await.map(drop)
    }

    async fn clear(&self) -> zbus::fdo::Result<()> {
        self.ask(Request::Clear).await.map(drop)
    }

    async fn paused(&self) -> zbus::fdo::Result<bool> {
        self.ask(Request::Paused)
            .await
            .map(|answer| answer == "true")
    }

    async fn set_paused(&self, paused: bool) -> zbus::fdo::Result<()> {
        self.ask(|reply| Request::SetPaused(paused, reply))
            .await
            .map(drop)
    }

    async fn selection(&self) -> zbus::fdo::Result<(u64, bool)> {
        let answer = self.ask(Request::Selection).await?;
        answer
            .split_once(' ')
            .and_then(|(number, private)| Some((number.parse().ok()?, private.parse().ok()?)))
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("not an answer: {answer}")))
    }

    /// The history changed; call `List` again.
    #[zbus(signal)]
    async fn changed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
}

#[derive(Default)]
struct Link {
    connection: Option<zbus::Connection>,
    /// A signal is on its way and has not been sent yet, so another change needs none of its own.
    pending: bool,
}

/// Tells the bus that the history changed.
#[derive(Clone, Default)]
pub struct Notifier(Rc<RefCell<Link>>);

impl Notifier {
    pub fn changed(&self) {
        let mut link = self.0.borrow_mut();
        let Some(connection) = link.connection.clone() else {
            return;
        };
        if std::mem::replace(&mut link.pending, true) {
            return;
        }
        let link = self.0.clone();
        glib::spawn_future_local(async move {
            link.borrow_mut().pending = false;
            let _ = connection
                .emit_signal(None::<&str>, PATH, NAME, "Changed", &())
                .await;
        });
    }
}

/// Takes the name and serves the calls on the main context, answering them with `handle` (on the main thread). A failure
/// to get the name is only printed, since the launcher works without it.
///
/// A limit: nobody can take the name from a running launcher, but a program that takes it while none runs (during a
/// restart, say) keeps it, and answers in the launcher's place.
pub fn serve(notifier: &Notifier, handle: impl Fn(Request) + 'static) {
    HANDLER.with_borrow_mut(|handler| *handler = Some(Rc::new(handle)));
    let link = notifier.0.clone();
    glib::spawn_future_local(async move {
        let connection = zbus::connection::Builder::session()
            .name(NAME)
            // Nobody else gets to say that a password is none.
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .serve_at(PATH, Clipboard1)
            .build()
            .await;
        match connection {
            Ok(connection) => link.borrow_mut().connection = Some(connection),
            Err(error) => eprintln!("launcher: {NAME} is not served: {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = std::pin::pin!(future);
        loop {
            if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_reply_reaches_the_call_from_another_thread() {
        let (reply, answer) = reply();
        let thread = std::thread::spawn(move || reply.send(Ok("[]".to_owned())));
        assert_eq!(block_on(answer), Ok("[]".to_owned()));
        thread.join().unwrap();
    }

    #[test]
    fn a_reply_dropped_unanswered_ends_the_call_with_an_error() {
        let (reply, answer) = reply();
        drop(reply);
        assert!(block_on(answer).is_err());
    }
}

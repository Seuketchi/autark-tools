//! `org.autark.Displays1` on the session bus, for Settings › Display. Monitors go over the bus as
//! JSON: `List()` gives the heads (`layout::Head`), `Apply()` takes outputs (`layout::Output`) by id or connector, and `Project()` goes
//! to the next way of using the screens (the projection key) and says which.

use std::sync::{Arc, Mutex};

use zbus::object_server::SignalEmitter;

use crate::layout::Output;

pub const PATH: &str = "/org/autark/Displays1";

/// What a caller asks the daemon to do.
pub enum Request {
    Apply(Vec<Output>),
    /// Applied but not remembered: it goes back by itself unless kept (see `trial`).
    Try(Vec<Output>),
    Keep,
    Revert,
    Project,
}

/// The daemon's answer: what to tell the person (empty for an apply), or why not.
pub type Reply = async_channel::Sender<Result<String, String>>;

async fn ask(
    requests: &async_channel::Sender<(Request, Reply)>,
    request: Request,
) -> zbus::fdo::Result<String> {
    let (reply, answer) = async_channel::bounded(1);
    requests
        .send((request, reply))
        .await
        .map_err(|_| zbus::fdo::Error::Failed("the daemon is stopping".into()))?;
    answer
        .recv()
        .await
        .map_err(|_| zbus::fdo::Error::Failed("no answer".into()))?
        .map_err(zbus::fdo::Error::Failed)
}

pub struct Displays {
    /// The heads as JSON, kept current by the daemon.
    pub heads: Arc<Mutex<String>>,
    pub requests: async_channel::Sender<(Request, Reply)>,
}

#[zbus::interface(name = "org.autark.Displays1")]
impl Displays {
    /// Every connected monitor with its modes and how it's set now.
    async fn list(&self) -> String {
        self.heads.lock().unwrap().clone()
    }

    /// Sets monitors as given (others stay as they are), and remembers it for this set of monitors.
    async fn apply(&self, outputs: &str) -> zbus::fdo::Result<()> {
        let outputs: Vec<Output> = serde_json::from_str(outputs)
            .map_err(|error| zbus::fdo::Error::InvalidArgs(error.to_string()))?;
        ask(&self.requests, Request::Apply(outputs))
            .await
            .map(|_| ())
    }

    /// Sets monitors as given but only for `trial::KEEP_FOR`: `Keep()` remembers it, and without that (or with
    /// `Revert()`) the remembered layout comes back.
    #[zbus(name = "Try")]
    async fn try_outputs(&self, outputs: &str) -> zbus::fdo::Result<()> {
        let outputs: Vec<Output> = serde_json::from_str(outputs)
            .map_err(|error| zbus::fdo::Error::InvalidArgs(error.to_string()))?;
        ask(&self.requests, Request::Try(outputs)).await.map(|_| ())
    }

    /// Keeps what `Try()` set; fails when it already went back.
    async fn keep(&self) -> zbus::fdo::Result<()> {
        ask(&self.requests, Request::Keep).await.map(|_| ())
    }

    /// Goes back from a `Try()` now.
    async fn revert(&self) -> zbus::fdo::Result<()> {
        ask(&self.requests, Request::Revert).await.map(|_| ())
    }

    /// The projection key: the next of the laptop's panel only, the panel and the others side by side, the others only. Remembered like an
    /// apply. Says which it chose, for a pop-up; fails (changing nothing) when no other screen is connected.
    async fn project(&self) -> zbus::fdo::Result<String> {
        ask(&self.requests, Request::Project).await
    }

    /// The heads changed: plugged in, unplugged, or set differently.
    #[zbus(signal)]
    pub async fn changed(emitter: &SignalEmitter<'_>, heads: &str) -> zbus::Result<()>;
}

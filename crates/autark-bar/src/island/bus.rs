//! `org.autark.Island1` at `/org/autark/Island`: what a shortcut or a script can ask of the Island. It runs in the bar and in
//! `--island-only` mode alike, since both start the Island.
//!
//! - `Open(s)`: opens the card on a page, given by its id (`music`) or by its shortcut letter (`m`). If the card is
//!   already open on that page, it closes instead, so the one shortcut opens and closes.
//! - `ShowGrid()`: opens the card on the module grid.
//! - `Close()`: closes the card.
//! - `Quiet(b)`: `true` closes the card and the strip and holds banners and pages back, `false` lets them come again. The
//!   launcher asks for it while it is open. Quiet also ends when whoever asked leaves the bus, so it must be asked on a
//!   connection that is kept.
//! - `Assistant(name, state, words, answer)`: a voice assistant says what it is doing. `state` is `waiting`, `listening`,
//!   `finding`, `speaking`, `stranger` (a voice it does not know) or `off` (connected, but not listening); `words` go in the
//!   closed Island and `answer` is its last answer, for its card. It is shown until whoever said it leaves the bus, so it must
//!   be said on a connection that is kept.
//! - `AssistantListen(b)`, a signal: the person turned its listening on or off on the card. The assistant does it, and says
//!   its new state.
//!
//! The calls are forwarded to the main thread over a channel; nothing here touches a widget.

use futures_util::StreamExt;
use futures_util::future::{Either, select, try_join3};
use zbus::names::UniqueName;
use zbus::object_server::SignalEmitter;

use super::{live, registry};

pub const NAME: &str = "org.autark.Island1";
pub const PATH: &str = "/org/autark/Island";

/// What was asked, with a page already named by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Open(&'static str),
    ShowGrid,
    Close,
    /// The launcher is open (`true`), or nothing asks for quiet any more.
    Quiet(bool),
    /// What the assistant is doing, or nothing once it has left the bus.
    Assistant(Option<Assistant>),
}

/// A connected voice assistant, in its own words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assistant {
    pub name: String,
    /// None: it is turned off.
    pub state: Option<live::Assistant>,
    pub words: String,
    pub answer: String,
}

/// `text` on one line, cut to `most` characters: what another program sends is never laid out whole.
fn short(text: &str, most: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(most).collect()
}

/// What `Assistant(…)` was given, or why it is refused.
fn assistant(name: &str, state: &str, words: &str, answer: &str) -> Result<Assistant, String> {
    let state = match state {
        "off" => None,
        word => Some(live::Assistant::named(word).ok_or(format!("no such state: {word}"))?),
    };
    let name = short(name, 24);
    if name.is_empty() {
        return Err("an assistant has a name".to_owned());
    }
    Ok(Assistant {
        name,
        state,
        words: short(words, 120),
        answer: short(answer, 600),
    })
}

/// The id of the module `name` stands for: its id, or its shortcut letter (either case). Nothing for anything else.
pub fn module_id(name: &str) -> Option<&'static str> {
    let name = name.trim();
    registry::module(&name.to_ascii_lowercase())
        .or_else(|| {
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(letter), None) => registry::module_by_key(letter),
                _ => None,
            }
        })
        .map(|m| m.id)
}

/// What the Island does with `Open(page)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// Show the page: open the card if it is closed, and leave the grid for the page.
    Show,
    /// The card is open on this page already: close it.
    Close,
}

/// `Open` on the page that is open closes the card; on any other page, or while the grid shows, it opens that page.
pub fn opening(card_open: bool, grid: bool, shown: Option<&str>, page: &str) -> Opening {
    if card_open && !grid && shown == Some(page) {
        Opening::Close
    } else {
        Opening::Show
    }
}

struct Island1 {
    requests: async_channel::Sender<Request>,
    /// Who asked for quiet last, or nobody once it was taken back (see [`release_when_gone`]).
    holder: async_channel::Sender<Option<UniqueName<'static>>>,
    /// Who the assistant is (see [`release_when_gone`]).
    assistant: async_channel::Sender<Option<UniqueName<'static>>>,
}

#[zbus::interface(name = "org.autark.Island1")]
impl Island1 {
    async fn open(&self, page: &str) -> zbus::fdo::Result<()> {
        let id = module_id(page)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no such page: {page}")))?;
        self.send(Request::Open(id)).await
    }

    async fn show_grid(&self) -> zbus::fdo::Result<()> {
        self.send(Request::ShowGrid).await
    }

    async fn close(&self) -> zbus::fdo::Result<()> {
        self.send(Request::Close).await
    }

    async fn quiet(
        &self,
        on: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        self.send(Request::Quiet(on)).await?;
        let holder = header.sender().filter(|_| on).map(UniqueName::to_owned);
        // Fails only once nobody watches, as when the Island is being turned off.
        let _ = self.holder.send(holder).await;
        Ok(())
    }

    async fn assistant(
        &self,
        name: &str,
        state: &str,
        words: &str,
        answer: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let said = assistant(name, state, words, answer).map_err(zbus::fdo::Error::InvalidArgs)?;
        self.send(Request::Assistant(Some(said))).await?;
        let _ = self
            .assistant
            .send(header.sender().map(UniqueName::to_owned))
            .await;
        Ok(())
    }

    #[zbus(signal)]
    async fn assistant_listen(emitter: &SignalEmitter<'_>, on: bool) -> zbus::Result<()>;
}

impl Island1 {
    async fn send(&self, request: Request) -> zbus::fdo::Result<()> {
        self.requests
            .send(request)
            .await
            .map_err(|_| zbus::fdo::Error::Failed("the Island has closed".into()))
    }
}

/// Takes the name and serves the calls until the process ends. Run it on the main context; the requests come out of
/// `requests`' other end, and what the person does to the assistant's switch goes in at `switched`'s.
pub async fn serve(
    requests: async_channel::Sender<Request>,
    switched: async_channel::Receiver<bool>,
) -> zbus::Result<()> {
    serve_on(zbus::connection::Builder::session(), requests, switched).await
}

/// [`serve`] on the bus `builder` connects to. The connection is held by this future alone: when it is dropped (the task is
/// aborted, as when the Island is turned off) the name is let go of.
async fn serve_on(
    builder: zbus::connection::Builder<'_>,
    requests: async_channel::Sender<Request>,
    switched: async_channel::Receiver<bool>,
) -> zbus::Result<()> {
    let (holder, held) = async_channel::unbounded();
    let (assistant, assisting) = async_channel::unbounded();
    let island = Island1 {
        requests: requests.clone(),
        holder,
        assistant,
    };
    let connection = builder.name(NAME).serve_at(PATH, island).build().await?;
    let emitter = SignalEmitter::new(&connection, PATH)?;
    try_join3(
        release_when_gone(&connection, held, &requests, Request::Quiet(false)),
        release_when_gone(&connection, assisting, &requests, Request::Assistant(None)),
        async {
            while let Ok(on) = switched.recv().await {
                Island1::assistant_listen(&emitter, on).await?;
            }
            Ok(())
        },
    )
    .await?;
    std::future::pending::<()>().await;
    Ok(())
}

/// Asks for `gone` when a caller leaves the bus without taking back what it asked: a launcher that died must not leave the
/// Island mute, nor an assistant that died its sign. Only the holder's name is listened for, so other programs coming and going wake nothing.
async fn release_when_gone(
    connection: &zbus::Connection,
    held: async_channel::Receiver<Option<UniqueName<'static>>>,
    requests: &async_channel::Sender<Request>,
    gone_request: Request,
) -> zbus::Result<()> {
    let dbus = zbus::fdo::DBusProxy::new(connection).await?;
    let mut word = held.recv().await;
    while let Ok(holder) = word {
        let Some(holder) = holder else {
            word = held.recv().await;
            continue;
        };
        let mut gone = dbus
            .receive_name_owner_changed_with_args(&[(0, holder.as_str())])
            .await?;
        // It may have left before anyone was listening.
        if dbus.name_has_owner(holder.clone().into()).await? {
            match select(Box::pin(held.recv()), gone.next()).await {
                Either::Left((next, _)) => {
                    word = next;
                    continue;
                }
                Either::Right(_) => {}
            }
        }
        // The other end is gone only with the Island.
        let _ = requests.send(gone_request.clone()).await;
        word = held.recv().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus daemon of the test's own, stopped when dropped.
    struct Daemon(std::process::Child);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A private bus and its address.
    fn private_bus() -> (Daemon, String) {
        use std::io::BufRead;

        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        (Daemon(child), address.trim().to_owned())
    }

    /// The next request, or a failure if none comes.
    fn next(requests: &async_channel::Receiver<Request>) -> Request {
        for _ in 0..500 {
            if let Ok(request) = requests.try_recv() {
                return request;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("no request in ten seconds");
    }

    #[test]
    fn an_assistants_words_are_checked_and_cut() {
        let said = assistant("  Ada ", "speaking", "It is\n  six.", &"a ".repeat(900)).unwrap();
        assert_eq!(said.name, "Ada");
        assert_eq!(said.state, Some(live::Assistant::Speaking));
        assert_eq!(said.words, "It is six.");
        assert_eq!(said.answer.chars().count(), 600);
        assert_eq!(assistant("Ada", "off", "", "").unwrap().state, None);
        assert!(assistant("Ada", "dancing", "", "").is_err());
        assert!(assistant(" ", "waiting", "", "").is_err());
    }

    #[test]
    fn an_assistant_is_shown_until_it_leaves_the_bus_and_hears_its_switch() {
        let (_daemon, address) = private_bus();
        let (requests, heard) = async_channel::unbounded();
        let (switch, switched) = async_channel::unbounded();
        let serving = address.clone();
        std::thread::spawn(move || {
            zbus::block_on(serve_on(
                zbus::connection::Builder::address(serving.as_str()),
                requests,
                switched,
            ))
        });
        let caller =
            zbus::block_on(zbus::connection::Builder::address(address.as_str()).build()).unwrap();
        let args = ("Ada", "waiting", "", "");
        for _ in 0..500 {
            let said = caller.call_method(Some(NAME), PATH, Some(NAME), "Assistant", &args);
            if zbus::block_on(said).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            matches!(next(&heard), Request::Assistant(Some(a)) if a.state == Some(live::Assistant::Waiting))
        );
        let on = zbus::block_on(async {
            let proxy = zbus::Proxy::new(&caller, NAME, PATH, NAME).await.unwrap();
            let mut signals = proxy.receive_signal("AssistantListen").await.unwrap();
            switch.send(false).await.unwrap();
            let signal = signals.next().await.unwrap();
            signal.body().deserialize::<bool>().unwrap()
        });
        assert!(!on);
        zbus::block_on(caller.close()).unwrap();
        assert_eq!(next(&heard), Request::Assistant(None));
    }

    #[test]
    fn quiet_lasts_until_it_is_taken_back_or_its_caller_leaves_the_bus() {
        let (_daemon, address) = private_bus();
        let (requests, heard) = async_channel::unbounded();
        let serving = address.clone();
        std::thread::spawn(move || {
            zbus::block_on(serve_on(
                zbus::connection::Builder::address(serving.as_str()),
                requests,
                async_channel::unbounded().1,
            ))
        });
        let connect = || {
            zbus::block_on(zbus::connection::Builder::address(address.as_str()).build()).unwrap()
        };
        let quiet = |caller: &zbus::Connection, on: bool| {
            zbus::block_on(caller.call_method(Some(NAME), PATH, Some(NAME), "Quiet", &(on,)))
        };
        let launcher = connect();
        // The Island takes its name a moment after it starts.
        let mut tries = 0;
        while let Err(err) = quiet(&launcher, true) {
            tries += 1;
            assert!(tries < 500, "{err}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(next(&heard), Request::Quiet(true));
        quiet(&launcher, false).unwrap();
        assert_eq!(next(&heard), Request::Quiet(false));
        quiet(&launcher, true).unwrap();
        assert_eq!(next(&heard), Request::Quiet(true));
        // Another caller coming and going says nothing about the launcher.
        drop(connect());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(heard.is_empty(), "{:?}", heard.try_recv());
        drop(launcher);
        assert_eq!(next(&heard), Request::Quiet(false), "the launcher is gone");
    }

    #[test]
    fn dropping_the_serving_future_lets_go_of_the_name_on_a_private_bus() {
        let (_daemon, address) = private_bus();

        zbus::block_on(async {
            let timeout = |seconds| {
                let (sender, receiver) = async_channel::bounded::<()>(1);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(seconds));
                    let _ = sender.send_blocking(());
                });
                async move { receiver.recv().await }
            };
            let observer = zbus::connection::Builder::address(address.as_str())
                .build()
                .await
                .unwrap();
            let dbus = zbus::fdo::DBusProxy::new(&observer).await.unwrap();
            let mut changes = dbus
                .receive_name_owner_changed_with_args(&[(0, NAME)])
                .await
                .unwrap();

            let (requests, _heard) = async_channel::unbounded();
            let serving = Box::pin(serve_on(
                zbus::connection::Builder::address(address.as_str()),
                requests,
                async_channel::unbounded().1,
            ));
            // The name is taken while the future is polled...
            let Either::Right((owned, serving)) =
                select(serving, Box::pin(async { changes.next().await })).await
            else {
                panic!("serving ended");
            };
            let owned = owned.expect("the name appeared");
            let args = owned.args().unwrap();
            assert!(args.new_owner().is_some(), "{args:?}");

            // ...and let go of when it is dropped, as aborting the task drops it.
            drop(serving);
            let released = select(Box::pin(changes.next()), Box::pin(timeout(10))).await;
            let Either::Left((change, _)) = released else {
                panic!("the name was still owned ten seconds after the future was dropped");
            };
            let change = change.expect("the name changed");
            let args = change.args().unwrap();
            assert!(args.new_owner().is_none(), "{args:?}");
        });
    }

    #[test]
    fn a_page_is_named_by_its_id_or_its_letter_in_either_case() {
        assert_eq!(module_id("music"), Some("music"));
        assert_eq!(module_id("Music"), Some("music"));
        assert_eq!(module_id("m"), Some("music"));
        assert_eq!(module_id(" G "), Some("agents"));
        assert_eq!(module_id("agents"), Some("agents"));
        for bad in ["", "o", "mm", "nothing", "grid"] {
            assert_eq!(module_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn open_on_the_page_that_is_open_closes_the_card_and_otherwise_shows_the_page() {
        assert_eq!(opening(true, false, Some("music"), "music"), Opening::Close);
        assert_eq!(opening(true, false, Some("agents"), "music"), Opening::Show);
        assert_eq!(opening(false, false, Some("music"), "music"), Opening::Show);
        // With the grid showing, the page behind it is not "open": it is shown.
        assert_eq!(opening(true, true, Some("music"), "music"), Opening::Show);
        assert_eq!(opening(true, false, None, "music"), Opening::Show);
    }
}

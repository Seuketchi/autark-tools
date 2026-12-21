//! `org.autark.Island1` at `/org/autark/Island`: what a shortcut or a script can ask of the Island. It runs in the bar and in
//! `--island-only` mode alike, since both start the Island.
//!
//! - `Open(s)`: opens the card on a page, given by its id (`music`) or by its shortcut letter (`m`). If the card is
//!   already open on that page, it closes instead, so the one shortcut opens and closes.
//! - `ShowGrid()`: opens the card on the module grid.
//! - `Close()`: closes the card.
//!
//! The calls are forwarded to the main thread over a channel; nothing here touches a widget.

use super::registry;

pub const NAME: &str = "org.autark.Island1";
pub const PATH: &str = "/org/autark/Island";

/// What was asked, with a page already named by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Open(&'static str),
    ShowGrid,
    Close,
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
/// `requests`' other end.
pub async fn serve(requests: async_channel::Sender<Request>) -> zbus::Result<()> {
    serve_on(zbus::connection::Builder::session(), requests).await
}

/// [`serve`] on the bus `builder` connects to. The connection is held by this future alone: when it is dropped (the task is
/// aborted, as when the Island is turned off) the name is let go of.
async fn serve_on(
    builder: zbus::connection::Builder<'_>,
    requests: async_channel::Sender<Request>,
) -> zbus::Result<()> {
    let _connection = builder
        .name(NAME)
        .serve_at(PATH, Island1 { requests })
        .build()
        .await?;
    std::future::pending::<()>().await;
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

    #[test]
    fn dropping_the_serving_future_lets_go_of_the_name_on_a_private_bus() {
        use std::io::BufRead;

        use futures_util::StreamExt;
        use futures_util::future::{Either, select};

        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let _daemon = Daemon(child);
        let address = address.trim().to_owned();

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

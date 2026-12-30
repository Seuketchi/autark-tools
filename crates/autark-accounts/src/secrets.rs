//! The Secret Service keyring (oo7-daemon on Autark, GNOME Keyring elsewhere), spoken to directly over D-Bus
//! in the "plain" algorithm, which only this user's processes can reach. Each secret is filed under
//! `application = autark-accounts`, `account = <id>`, `kind = password`, `refresh_token`
//! or `token` (a manor's).

use std::collections::HashMap;

use futures_util::StreamExt;
use zbus::{OwnedObjectPath, OwnedVariant as OwnedValue, Variant as Value};

const SERVICE: &str = "org.freedesktop.secrets";

/// What a read says when the keyring is there but locked. Apps that get this message back from the accounts
/// service (see [`is_locked`]) can offer to unlock it with the service's `Unlock` call.
pub const LOCKED: &str = "the keyring is locked";

/// Whether an error from the accounts service (or from [`read`]) means "the keyring is locked", so the app
/// can show an Unlock button next to it instead of only the message.
pub fn is_locked(message: &str) -> bool {
    message.contains(LOCKED)
}

fn attributes<'a>(account: &'a str, kind: &'a str) -> HashMap<&'static str, &'a str> {
    HashMap::from([
        ("application", "autark-accounts"),
        ("account", account),
        ("kind", kind),
    ])
}

async fn proxy<'a>(
    connection: &zbus::Connection,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<zbus::Proxy<'a>> {
    zbus::Proxy::new(connection, SERVICE, path, interface).await
}

/// The secret filed for `account`, if there is one and the keyring is unlocked.
pub async fn read(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
) -> Result<String, String> {
    read_inner(connection, account, kind)
        .await
        .map_err(|err| format!("the keyring: {err}"))
}

async fn read_inner(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
) -> zbus::Result<String> {
    let service = proxy(
        connection,
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await?;
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = service
        .call("SearchItems", &(attributes(account, kind),))
        .await?;
    let Some(item) = unlocked.first() else {
        let why = if locked.is_empty() {
            "no secret saved for this account"
        } else {
            LOCKED
        };
        return Err(zbus::Error::Failure(why.to_owned()));
    };
    let (_, session): (OwnedValue, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Value::from("")))
        .await?;
    let item = proxy(connection, item.as_str(), "org.freedesktop.Secret.Item").await?;
    let secret: zbus::Result<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)> =
        item.call("GetSecret", &(&session,)).await;
    if let Ok(session) = proxy(
        connection,
        session.as_str(),
        "org.freedesktop.Secret.Session",
    )
    .await
    {
        let _ = session.call_noreply("Close", &()).await;
    }
    String::from_utf8(secret?.2)
        .map_err(|_| zbus::Error::Failure("the saved secret isn't text".to_owned()))
}

/// Like [`read`], but a locked keyring is asked to unlock (its own prompt) and the read tried once more.
pub async fn read_or_unlock(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
) -> Result<String, String> {
    match read(connection, account, kind).await {
        Err(err) if is_locked(&err) => {
            unlock(connection).await?;
            read(connection, account, kind).await
        }
        other => other,
    }
}

/// Files `secret` for `account`, replacing the one there. The keyring may ask for its own password first;
/// dismissing that is an error.
pub async fn store(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
    label: &str,
    secret: &str,
) -> Result<(), String> {
    store_inner(connection, account, kind, label, secret)
        .await
        .map_err(|err| format!("the keyring: {err}"))
}

async fn store_inner(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
    label: &str,
    secret: &str,
) -> zbus::Result<()> {
    let service = proxy(
        connection,
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await?;
    let (_, session): (OwnedValue, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Value::from("")))
        .await?;
    let result = async {
        let collection = unlock_default(connection, &service).await?;
        let properties = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Value::from(label)),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Value::from(attributes(account, kind)),
            ),
        ]);
        let secret = (
            session.clone(),
            Vec::<u8>::new(),
            secret.as_bytes(),
            "text/plain",
        );
        let collection = proxy(
            connection,
            collection.as_str(),
            "org.freedesktop.Secret.Collection",
        )
        .await?;
        let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
            .call("CreateItem", &(properties, secret, true))
            .await?;
        prompted(connection, &prompt)
            .await?
            .map(drop)
            .ok_or_else(|| zbus::Error::Failure("the keyring did not save it".to_owned()))
    }
    .await;
    if let Ok(session) = proxy(
        connection,
        session.as_str(),
        "org.freedesktop.Secret.Session",
    )
    .await
    {
        let _ = session.call_noreply("Close", &()).await;
    }
    result
}

/// Unlocks the default keyring: the keyring's own prompt asks for its password if it needs one. Does nothing
/// when it is already unlocked. Dismissing the prompt is an error.
pub async fn unlock(connection: &zbus::Connection) -> Result<(), String> {
    async {
        let service = proxy(
            connection,
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        )
        .await?;
        unlock_default(connection, &service).await.map(drop)
    }
    .await
    .map_err(|err: zbus::Error| format!("the keyring: {err}"))
}

/// Unlocks the default collection and returns its path.
async fn unlock_default(
    connection: &zbus::Connection,
    service: &zbus::Proxy<'_>,
) -> zbus::Result<OwnedObjectPath> {
    let collection: OwnedObjectPath = service.call("ReadAlias", &("default",)).await?;
    if collection.as_str() == "/" {
        return Err(zbus::Error::Failure(
            "there is no default keyring; create one first".to_owned(),
        ));
    }
    let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
        service.call("Unlock", &(vec![collection.clone()],)).await?;
    if prompted(connection, &prompt).await?.is_none() {
        return Err(zbus::Error::Failure(
            "the keyring was not unlocked".to_owned(),
        ));
    }
    Ok(collection)
}

/// Whether anything is filed for `account` as `kind`. A locked item counts, and is left locked.
pub async fn filed(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
) -> Result<bool, String> {
    async {
        let service = proxy(
            connection,
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        )
        .await?;
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = service
            .call("SearchItems", &(attributes(account, kind),))
            .await?;
        Ok(!unlocked.is_empty() || !locked.is_empty())
    }
    .await
    .map_err(|err: zbus::Error| format!("the keyring: {err}"))
}

/// Forgets what is filed for `account` (every kind), if anything is. A locked keyring is asked to unlock first.
/// An error (no keyring service, or a prompt dismissed) means the secret may still be there.
pub async fn remove(connection: &zbus::Connection, account: &str) -> Result<(), String> {
    let every = HashMap::from([("application", "autark-accounts"), ("account", account)]);
    remove_inner(connection, every)
        .await
        .map_err(|err| format!("the keyring: {err}"))
}

/// Like [`remove`], but only what is filed as `kind`.
pub async fn remove_kind(
    connection: &zbus::Connection,
    account: &str,
    kind: &str,
) -> Result<(), String> {
    remove_inner(connection, attributes(account, kind))
        .await
        .map_err(|err| format!("the keyring: {err}"))
}

async fn remove_inner(
    connection: &zbus::Connection,
    attributes: HashMap<&str, &str>,
) -> zbus::Result<()> {
    let service = proxy(
        connection,
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await?;
    let search = async || -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)> {
        service.call("SearchItems", &(&attributes,)).await
    };
    let kept = || zbus::Error::Failure(format!("{LOCKED}, so the secret was not removed"));
    let (mut unlocked, locked) = search().await?;
    if !locked.is_empty() {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            service.call("Unlock", &(&locked,)).await?;
        if prompted(connection, &prompt).await?.is_none() {
            return Err(kept());
        }
        let still_locked;
        (unlocked, still_locked) = search().await?;
        if !still_locked.is_empty() {
            return Err(kept());
        }
    }
    for item in unlocked {
        let item = proxy(connection, item.as_str(), "org.freedesktop.Secret.Item").await?;
        let prompt: OwnedObjectPath = item.call("Delete", &()).await?;
        if prompted(connection, &prompt).await?.is_none() {
            return Err(zbus::Error::Failure(
                "the secret was not removed".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Shows the keyring's prompt, if it has one, and waits for it: `None` when it was dismissed.
async fn prompted(
    connection: &zbus::Connection,
    prompt: &OwnedObjectPath,
) -> zbus::Result<Option<OwnedValue>> {
    if prompt.as_str() == "/" {
        return Ok(Some(OwnedValue::from(0u8)));
    }
    let prompt = proxy(connection, prompt.as_str(), "org.freedesktop.Secret.Prompt").await?;
    let mut completed = prompt.receive_signal("Completed").await?;
    prompt.call::<_, _, ()>("Prompt", &("",)).await?;
    let Some(message) = completed.next().await else {
        return Ok(None);
    };
    let (dismissed, result): (bool, OwnedValue) = message.body().deserialize()?;
    Ok((!dismissed).then_some(result))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

    /// Just enough of the Secret Service for a locked keyring: it finds the item in the locked list until
    /// `Unlock` has been called.
    struct FakeService {
        unlocked: Arc<AtomicBool>,
        /// How many times `Unlock` was called.
        unlocks: Arc<AtomicUsize>,
    }

    /// The one item it holds: the password `hunter2`.
    struct FakeItem;

    #[zbus::interface(name = "org.freedesktop.Secret.Item")]
    impl FakeItem {
        fn get_secret(
            &self,
            session: OwnedObjectPath,
        ) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
            (
                session,
                vec![],
                b"hunter2".to_vec(),
                "text/plain".to_owned(),
            )
        }
    }

    #[zbus::interface(name = "org.freedesktop.Secret.Service")]
    impl FakeService {
        fn search_items(
            &self,
            _attributes: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            let item = OwnedObjectPath::try_from(format!("{COLLECTION}/1")).unwrap();
            if self.unlocked.load(Ordering::SeqCst) {
                (vec![item], vec![])
            } else {
                (vec![], vec![item])
            }
        }

        fn open_session(
            &self,
            _algorithm: String,
            _input: OwnedValue,
        ) -> (OwnedValue, OwnedObjectPath) {
            (
                OwnedValue::try_from(Value::from("")).unwrap(),
                OwnedObjectPath::try_from("/org/freedesktop/secrets/session/1").unwrap(),
            )
        }

        fn read_alias(&self, _name: String) -> OwnedObjectPath {
            OwnedObjectPath::try_from(COLLECTION).unwrap()
        }

        fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
            self.unlocked.store(true, Ordering::SeqCst);
            self.unlocks.fetch_add(1, Ordering::SeqCst);
            (objects, OwnedObjectPath::try_from("/").unwrap())
        }
    }

    /// A private bus (`dbus-daemon`, stopped when this drops), so the fake keyring never touches the real one.
    struct PrivateBus {
        child: std::process::Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> Option<PrivateBus> {
            use std::io::BufRead;
            let mut child = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            let mut address = String::new();
            std::io::BufReader::new(child.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(PrivateBus {
                child,
                address: address.trim().to_owned(),
            })
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A client connection and the fake keyring's, both on the private bus.
    async fn fake_keyring(
        bus: &PrivateBus,
        unlocked: Arc<AtomicBool>,
        unlocks: Arc<AtomicUsize>,
    ) -> (zbus::Connection, zbus::Connection) {
        let server = zbus::connection::Builder::address(bus.address.as_str())
            .name(SERVICE)
            .serve_at(
                "/org/freedesktop/secrets",
                FakeService { unlocked, unlocks },
            )
            .serve_at(format!("{COLLECTION}/1"), FakeItem)
            .build()
            .await
            .unwrap();
        let client = zbus::connection::Builder::address(bus.address.as_str())
            .build()
            .await
            .unwrap();
        (client, server)
    }

    #[test]
    fn a_locked_keyring_says_so_and_unlock_opens_it() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus");
            return;
        };
        async_io::block_on(async {
            let unlocked = Arc::new(AtomicBool::new(false));
            let unlocks = Arc::new(AtomicUsize::new(0));
            let (client, _server) = fake_keyring(&bus, unlocked.clone(), unlocks.clone()).await;
            // Locked: the error is the one apps recognise, so they can offer to unlock.
            let err = read(&client, "ada", "password").await.unwrap_err();
            assert!(is_locked(&err), "{err}");
            assert!(!unlocked.load(Ordering::SeqCst));
            // The Unlock call opens it.
            unlock(&client).await.unwrap();
            assert!(unlocked.load(Ordering::SeqCst));
            // Unlocking again is harmless, and a read now finds the secret.
            unlock(&client).await.unwrap();
            assert_eq!(read(&client, "ada", "password").await.unwrap(), "hunter2");
        });
    }

    #[test]
    fn credentials_unlock_a_locked_keyring_once_and_read_again() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus");
            return;
        };
        async_io::block_on(async {
            let unlocked = Arc::new(AtomicBool::new(false));
            let unlocks = Arc::new(AtomicUsize::new(0));
            let (client, _server) = fake_keyring(&bus, unlocked.clone(), unlocks.clone()).await;
            // Locked: one Unlock (the keyring's own prompt), then the read that works.
            let secret = read_or_unlock(&client, "ada", "password").await;
            assert_eq!(secret.as_deref(), Ok("hunter2"));
            assert_eq!(unlocks.load(Ordering::SeqCst), 1);
            // Open already: no Unlock at all.
            let secret = read_or_unlock(&client, "ada", "password").await;
            assert_eq!(secret.as_deref(), Ok("hunter2"));
            assert_eq!(unlocks.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn a_locked_secret_counts_as_filed_and_is_not_unlocked_to_say_so() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: no dbus-daemon to run a private bus");
            return;
        };
        async_io::block_on(async {
            let unlocked = Arc::new(AtomicBool::new(false));
            let unlocks = Arc::new(AtomicUsize::new(0));
            let (client, _server) = fake_keyring(&bus, unlocked.clone(), unlocks.clone()).await;
            assert_eq!(filed(&client, "ada", "password").await, Ok(true));
            assert_eq!(unlocks.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn only_the_locked_message_counts_as_locked() {
        assert!(is_locked("the keyring: the keyring is locked"));
        assert!(!is_locked("the keyring: no secret saved for this account"));
    }
}

//! A WireGuard profile's private and preshared keys, in the user's Secret Service keyring (oo7-daemon on Autark,
//! GNOME Keyring elsewhere), spoken to directly over D-Bus as autark-accounts does, in the "plain" algorithm, which
//! only this user's processes can reach. Each key is filed under `application = autark-wireguard`,
//! `profile = <name>`, `kind = private-key` or `preshared-key`, and for the latter `peer = <its public key>`.
//! Run as the user; the root helper never opens a keyring.

use std::collections::HashMap;

use futures_util::StreamExt;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::wg_profile::{Conf, Key};

/// What every message about a locked keyring says.
pub const LOCKED: &str = "the keyring is locked";

/// Whether an error from here (or from the client's import and remove) means the keyring is locked.
pub fn is_locked(message: &str) -> bool {
    message.contains(LOCKED)
}

/// A profile's keys, as they were filed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    pub private: Key,
    /// One for each peer, in the profile's order.
    pub preshared: Vec<Option<Key>>,
}

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const PRIVATE: &str = "private-key";
const PRESHARED: &str = "preshared-key";

/// Files the keys `conf` holds under `profile`, replacing any there. A locked keyring is reported, not prompted for.
pub async fn store(connection: &zbus::Connection, profile: &str, conf: &Conf) -> Result<(), String> {
    let private = conf
        .private_key
        .as_ref()
        .ok_or("[Interface] has no PrivateKey")?;
    let mut keys = vec![(attributes(profile, PRIVATE, None), "private", private)];
    keys.extend(conf.peers.iter().filter_map(|peer| {
        let preshared = peer.preshared_key.as_ref()?;
        let attributes = attributes(profile, PRESHARED, Some(peer.public_key.as_str()));
        Some((attributes, "preshared", preshared))
    }));
    said(async {
        let service = service(connection).await?;
        let collection = default_collection(&service).await?;
        if is_shut(connection, &collection).await? {
            return Err(locked());
        }
        let collection = proxy(connection, collection.as_str(), "org.freedesktop.Secret.Collection").await?;
        let session = open(&service).await?;
        let filed = async {
            for (attributes, which, key) in keys {
                let label = format!("WireGuard {which} key ({profile})");
                let properties = HashMap::from([
                    ("org.freedesktop.Secret.Item.Label", Variant::from(label)),
                    ("org.freedesktop.Secret.Item.Attributes", Variant::from(attributes)),
                ]);
                let secret = (&session, Vec::<u8>::new(), key.as_str().as_bytes(), "text/plain");
                let (_, prompt): (OwnedObjectPath, OwnedObjectPath) =
                    collection.call("CreateItem", &(properties, secret, true)).await?;
                prompted(connection, &prompt, "the key was not saved").await?;
            }
            Ok(())
        }
        .await;
        close(connection, &session).await;
        filed
    })
    .await
}

/// The keys filed for `profile`, whose stored copy is `conf`.
pub async fn load(connection: &zbus::Connection, profile: &str, conf: &Conf) -> Result<Keys, String> {
    said(async {
        let service = service(connection).await?;
        let session = open(&service).await?;
        let read = async {
            let private = read(connection, &service, &session, attributes(profile, PRIVATE, None))
                .await?
                .ok_or_else(|| failure(&format!("no private key is saved for {profile}")))?;
            let mut preshared = Vec::new();
            for peer in &conf.peers {
                let wanted = attributes(profile, PRESHARED, Some(peer.public_key.as_str()));
                preshared.push(read(connection, &service, &session, wanted).await?);
            }
            Ok(Keys { private, preshared })
        }
        .await;
        close(connection, &session).await;
        read
    })
    .await
}

/// Forgets every key filed under `profile`. An error means they may still be there.
pub async fn remove(connection: &zbus::Connection, profile: &str) -> Result<(), String> {
    said(async {
        let service = service(connection).await?;
        let wanted = HashMap::from([("application", "autark-wireguard"), ("profile", profile)]);
        for item in search(connection, &service, wanted).await? {
            let item = proxy(connection, item.as_str(), "org.freedesktop.Secret.Item").await?;
            let prompt: OwnedObjectPath = item.call("Delete", &()).await?;
            prompted(connection, &prompt, "the key was not removed").await?;
        }
        Ok(())
    })
    .await
}

/// An error as it's told to a person.
async fn said<T>(work: impl Future<Output = zbus::Result<T>>) -> Result<T, String> {
    work.await.map_err(|error| match error {
        zbus::Error::Failure(why) => why,
        other => format!("the keyring: {other}"),
    })
}

fn failure(why: &str) -> zbus::Error {
    zbus::Error::Failure(why.to_owned())
}

fn locked() -> zbus::Error {
    failure(LOCKED)
}

fn attributes<'a>(
    profile: &'a str,
    kind: &'a str,
    peer: Option<&'a str>,
) -> HashMap<&'static str, &'a str> {
    let mut attributes = HashMap::from([
        ("application", "autark-wireguard"),
        ("profile", profile),
        ("kind", kind),
    ]);
    attributes.extend(peer.map(|peer| ("peer", peer)));
    attributes
}

async fn proxy<'a>(
    connection: &zbus::Connection,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<zbus::Proxy<'a>> {
    // Nothing cached: `Locked` is read as it is now.
    zbus::proxy::Builder::new(connection)
        .destination(SERVICE)
        .path(path)
        .interface(interface)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

async fn service(connection: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
    proxy(connection, ROOT, "org.freedesktop.Secret.Service").await
}

async fn default_collection(service: &zbus::Proxy<'_>) -> zbus::Result<OwnedObjectPath> {
    let collection: OwnedObjectPath = service.call("ReadAlias", &("default",)).await?;
    if collection.as_str() == "/" {
        return Err(failure("there is no default keyring; create one first"));
    }
    Ok(collection)
}

async fn is_shut(connection: &zbus::Connection, collection: &OwnedObjectPath) -> zbus::Result<bool> {
    let collection = proxy(connection, collection.as_str(), "org.freedesktop.Secret.Collection").await?;
    collection.get_property("Locked").await
}

/// The unlocked items with `wanted`. When there's none because the keyring is locked, that's the error.
async fn search(
    connection: &zbus::Connection,
    service: &zbus::Proxy<'_>,
    wanted: HashMap<&str, &str>,
) -> zbus::Result<Vec<OwnedObjectPath>> {
    let (unlocked, shut): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
        service.call("SearchItems", &(wanted,)).await?;
    // A locked keyring may list nothing at all, so an empty answer is checked.
    if !shut.is_empty()
        || (unlocked.is_empty() && is_shut(connection, &default_collection(service).await?).await?)
    {
        return Err(locked());
    }
    Ok(unlocked)
}

async fn open(service: &zbus::Proxy<'_>) -> zbus::Result<OwnedObjectPath> {
    let (_, session): (OwnedVariant, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Variant::from("")))
        .await?;
    Ok(session)
}

async fn close(connection: &zbus::Connection, session: &OwnedObjectPath) {
    if let Ok(session) = proxy(connection, session.as_str(), "org.freedesktop.Secret.Session").await {
        let _ = session.call_noreply("Close", &()).await;
    }
}

async fn read(
    connection: &zbus::Connection,
    service: &zbus::Proxy<'_>,
    session: &OwnedObjectPath,
    wanted: HashMap<&str, &str>,
) -> zbus::Result<Option<Key>> {
    let Some(item) = search(connection, service, wanted).await?.into_iter().next() else {
        return Ok(None);
    };
    let item = proxy(connection, item.as_str(), "org.freedesktop.Secret.Item").await?;
    let (_, _, secret, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
        item.call("GetSecret", &(session,)).await?;
    std::str::from_utf8(&secret)
        .ok()
        .and_then(Key::parse)
        .map(Some)
        .ok_or_else(|| failure("a saved key isn't a WireGuard key"))
}

/// Shows the keyring's prompt, if a change to it needs one, and waits for it; `refused` when it was dismissed.
async fn prompted(
    connection: &zbus::Connection,
    prompt: &OwnedObjectPath,
    refused: &str,
) -> zbus::Result<()> {
    if prompt.as_str() == "/" {
        return Ok(());
    }
    let prompt = proxy(connection, prompt.as_str(), "org.freedesktop.Secret.Prompt").await?;
    let mut completed = prompt.receive_signal("Completed").await?;
    prompt.call::<_, _, ()>("Prompt", &("",)).await?;
    let message = completed.next().await.ok_or_else(|| failure(refused))?;
    let (dismissed, _): (bool, OwnedVariant) = message.body().deserialize()?;
    if dismissed {
        return Err(failure(refused));
    }
    Ok(())
}

/// Just enough of the Secret Service, on a bus of the test's own, for the tests here and the client's.
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::{BTreeMap, HashMap};
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};

    use zbus::object_server::ObjectServer;
    use zbus::{OwnedObjectPath, OwnedVariant, Variant};

    const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

    #[derive(Default)]
    pub struct Ring {
        pub locked: bool,
        /// How many more items it will take before it fails.
        pub room: Option<usize>,
        pub items: BTreeMap<String, (HashMap<String, String>, Vec<u8>)>,
        made: usize,
    }

    type Shared = Arc<Mutex<Ring>>;

    fn path(text: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(text.to_owned()).unwrap()
    }

    struct Service(Shared);

    #[zbus::interface(name = "org.freedesktop.Secret.Service")]
    impl Service {
        fn search_items(
            &self,
            wanted: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            let ring = self.0.lock().unwrap();
            let found = ring
                .items
                .iter()
                .filter(|(_, (has, _))| wanted.iter().all(|(k, v)| has.get(k) == Some(v)))
                .map(|(item, _)| path(item))
                .collect();
            if ring.locked {
                (vec![], found)
            } else {
                (found, vec![])
            }
        }

        fn open_session(&self, _algorithm: String, _input: OwnedVariant) -> (OwnedVariant, OwnedObjectPath) {
            (
                OwnedVariant::try_from(Variant::from("")).unwrap(),
                path("/org/freedesktop/secrets/session/1"),
            )
        }

        fn read_alias(&self, _name: String) -> OwnedObjectPath {
            path(COLLECTION)
        }
    }

    struct Collection(Shared);

    #[zbus::interface(name = "org.freedesktop.Secret.Collection")]
    impl Collection {
        #[zbus(property)]
        fn locked(&self) -> bool {
            self.0.lock().unwrap().locked
        }

        async fn create_item(
            &self,
            #[zbus(object_server)] server: &ObjectServer,
            mut properties: HashMap<String, OwnedVariant>,
            secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
            replace: bool,
        ) -> zbus::fdo::Result<(OwnedObjectPath, OwnedObjectPath)> {
            let attributes = properties
                .remove("org.freedesktop.Secret.Item.Attributes")
                .unwrap();
            let attributes = HashMap::<String, String>::try_from(attributes).unwrap();
            let item = {
                let mut ring = self.0.lock().unwrap();
                if ring.locked || ring.room == Some(0) {
                    return Err(zbus::fdo::Error::Failed("no".to_owned()));
                }
                ring.room = ring.room.map(|room| room - 1);
                let same = ring.items.iter().find(|(_, (has, _))| replace && *has == attributes);
                let item = match same {
                    Some((item, _)) => item.clone(),
                    None => {
                        ring.made += 1;
                        format!("{COLLECTION}/{}", ring.made)
                    }
                };
                ring.items.insert(item.clone(), (attributes, secret.2));
                item
            };
            server.at(item.as_str(), Item(self.0.clone(), item.clone())).await.unwrap();
            Ok((path(&item), path("/")))
        }
    }

    struct Item(Shared, String);

    #[zbus::interface(name = "org.freedesktop.Secret.Item")]
    impl Item {
        fn get_secret(&self, session: OwnedObjectPath) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
            let secret = self.0.lock().unwrap().items[&self.1].1.clone();
            (session, vec![], secret, "text/plain".to_owned())
        }

        fn delete(&self) -> OwnedObjectPath {
            self.0.lock().unwrap().items.remove(&self.1);
            path("/")
        }
    }

    /// The bus's configuration, its socket in `folder`.
    fn config(folder: &std::path::Path) -> String {
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            folder.display()
        )
    }

    /// A private bus with the fake keyring on it. It has no service folders, so nothing installed here can be started
    /// on it, and the user's own keyring is never reached.
    pub struct Keyring {
        pub ring: Shared,
        /// The connection to use it with.
        pub client: zbus::Connection,
        _server: zbus::Connection,
        daemon: Child,
        _folder: tempfile::TempDir,
    }

    impl Drop for Keyring {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    impl Keyring {
        pub async fn start() -> Keyring {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("bus.conf");
            std::fs::write(&file, config(folder.path())).unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", file.display()))
                .args(["--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            // Nothing of the bus's may be outside the test's own folder.
            assert!(address.starts_with(&format!("unix:path={}/", folder.path().display())), "{address}");
            let ring = Shared::default();
            let server = zbus::connection::Builder::address(address.trim())
                .name("org.freedesktop.secrets")
                .serve_at("/org/freedesktop/secrets", Service(ring.clone()))
                .serve_at(COLLECTION, Collection(ring.clone()))
                .build()
                .await
                .unwrap();
            let client = zbus::connection::Builder::address(address.trim())
                .build()
                .await
                .unwrap();
            Keyring {
                ring,
                client,
                _server: server,
                daemon,
                _folder: folder,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wg_profile;

    const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const PUBLIC_2: &str = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=";
    const PRESHARED: &str = "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=";

    /// Two peers, the second alone with a preshared key.
    fn conf() -> Conf {
        wg_profile::parse(&format!(
            "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2\n\
             [Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 10.1.0.0/16\n\
             [Peer]\nPublicKey = {PUBLIC_2}\nPresharedKey = {PRESHARED}\nAllowedIPs = 10.2.0.0/16\n"
        ))
        .unwrap()
    }

    fn stored() -> Conf {
        wg_profile::parse(&wg_profile::render(&conf())).unwrap()
    }

    fn filed() -> Keys {
        Keys {
            private: Key::parse(PRIVATE).unwrap(),
            preshared: vec![None, Key::parse(PRESHARED)],
        }
    }

    #[test]
    fn keys_are_filed_read_back_and_removed_by_their_profile() {
        async_io::block_on(async {
            let keyring = fake::Keyring::start().await;
            let bus = &keyring.client;
            store(bus, "work", &conf()).await.unwrap();
            store(bus, "home", &conf()).await.unwrap();
            // Filed again, nothing is doubled.
            store(bus, "work", &conf()).await.unwrap();
            assert_eq!(keyring.ring.lock().unwrap().items.len(), 4);
            assert_eq!(load(bus, "work", &stored()).await, Ok(filed()));
            remove(bus, "work").await.unwrap();
            let why = load(bus, "work", &stored()).await.unwrap_err();
            assert!(why.contains("no private key") && !is_locked(&why), "{why}");
            assert_eq!(load(bus, "home", &stored()).await, Ok(filed()));
            assert_eq!(keyring.ring.lock().unwrap().items.len(), 2);
            // Nothing filed is nothing to remove.
            remove(bus, "work").await.unwrap();
        });
    }

    #[test]
    fn a_locked_keyring_is_reported_and_left_as_it_was() {
        async_io::block_on(async {
            let keyring = fake::Keyring::start().await;
            let bus = &keyring.client;
            keyring.ring.lock().unwrap().locked = true;
            let why = store(bus, "work", &conf()).await.unwrap_err();
            assert!(is_locked(&why), "{why}");
            assert!(keyring.ring.lock().unwrap().items.is_empty());
            // Empty and locked is still locked, not "no key".
            let why = load(bus, "work", &stored()).await.unwrap_err();
            assert!(is_locked(&why), "{why}");
            assert!(is_locked(&remove(bus, "work").await.unwrap_err()));

            keyring.ring.lock().unwrap().locked = false;
            store(bus, "work", &conf()).await.unwrap();
            keyring.ring.lock().unwrap().locked = true;
            assert!(is_locked(&load(bus, "work", &stored()).await.unwrap_err()));
            assert!(is_locked(&remove(bus, "work").await.unwrap_err()));
            assert_eq!(keyring.ring.lock().unwrap().items.len(), 2);
        });
    }
}

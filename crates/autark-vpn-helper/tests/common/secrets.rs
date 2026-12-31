//! Just enough of the Secret Service, on a bus of one's own, to stand in for the keyring: in this crate's tests (by
//! `wg_keys`) and behind examples/fake_vpn. Never on the live session bus: it takes the real keyring's name.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

#[derive(Default)]
pub struct Ring {
    pub locked: bool,
    /// How many more items it will take before it fails.
    pub room: Option<usize>,
    /// How many more items it will take before it locks, and says so.
    pub locks_after: Option<usize>,
    /// There's no default keyring.
    pub no_default: bool,
    /// Deleting an item asks first, and the prompt is never answered.
    pub confirms: bool,
    /// Whether that prompt was shown.
    pub prompted: bool,
    /// Unlocking asks first, and the prompt is dismissed: it stays locked.
    pub refuses: bool,
    /// While set, it takes no item: whoever files one waits.
    pub holds: bool,
    /// Whether someone is waiting so.
    pub held: bool,
    pub items: BTreeMap<String, (HashMap<String, String>, Vec<u8>)>,
    made: usize,
}

pub type Shared = Arc<Mutex<Ring>>;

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

    /// Unlocks at once, with no prompt, unless `refuses`.
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        let mut ring = self.0.lock().unwrap();
        if ring.refuses {
            return (vec![], path(PROMPT));
        }
        ring.locked = false;
        (objects, path("/"))
    }

    fn read_alias(&self, _name: String) -> OwnedObjectPath {
        if self.0.lock().unwrap().no_default {
            return path("/");
        }
        path(COLLECTION)
    }
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.Secret.Error")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    IsLocked(String),
}

const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";

/// A prompt nobody answers, or with `refuses` one that is dismissed.
struct Prompt(Shared);

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>, _window: String) {
        let refuses = {
            let mut ring = self.0.lock().unwrap();
            ring.prompted = true;
            ring.refuses
        };
        if refuses {
            Self::completed(&emitter, true, Variant::from("")).await.unwrap();
        }
    }

    #[zbus(signal)]
    async fn completed(emitter: &SignalEmitter<'_>, dismissed: bool, result: Variant<'_>) -> zbus::Result<()>;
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
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), Refusal> {
        let attributes = properties
            .remove("org.freedesktop.Secret.Item.Attributes")
            .unwrap();
        let attributes = HashMap::<String, String>::try_from(attributes).unwrap();
        while self.0.lock().unwrap().holds {
            self.0.lock().unwrap().held = true;
            async_io::Timer::after(std::time::Duration::from_millis(10)).await;
        }
        let item = {
            let mut ring = self.0.lock().unwrap();
            if ring.locks_after == Some(0) {
                ring.locked = true;
            }
            if ring.locked {
                return Err(Refusal::IsLocked("it's locked".to_owned()));
            }
            if ring.room == Some(0) {
                return Err(Refusal::ZBus(zbus::Error::Failure("no".to_owned())));
            }
            ring.room = ring.room.map(|room| room - 1);
            ring.locks_after = ring.locks_after.map(|left| left - 1);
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
        let mut ring = self.0.lock().unwrap();
        if ring.confirms {
            return path(PROMPT);
        }
        ring.items.remove(&self.1);
        path("/")
    }
}

/// `bus` with the keyring of `ring` on it, under the Secret Service's name.
pub fn serve<'a>(bus: zbus::connection::Builder<'a>, ring: &Shared) -> zbus::connection::Builder<'a> {
    bus.name("org.freedesktop.secrets")
        .serve_at("/org/freedesktop/secrets", Service(ring.clone()))
        .serve_at(COLLECTION, Collection(ring.clone()))
        .serve_at(PROMPT, Prompt(ring.clone()))
}

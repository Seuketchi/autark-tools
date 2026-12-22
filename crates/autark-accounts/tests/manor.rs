//! Manor accounts from the outside: the real binary as the service and as its command line, on a private
//! `dbus-daemon` with a fake keyring. Who asks is decided by the program's name, so the asker is this test binary
//! copied under that name. Nothing here reaches your own bus, keyring or accounts file.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_accounts::client::AccountsProxy;
use autark_accounts::model::{Account, Auth};
use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

const BINARY: &str = env!("CARGO_BIN_EXE_autark-accounts");
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const TOKEN: &str = "fixture-token-not-real";

/// What the fake keyring holds: each item's path, attributes and secret.
type Items = Arc<Mutex<HashMap<String, (HashMap<String, String>, Vec<u8>)>>>;

struct Service(Items);

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn search_items(
        &self,
        wanted: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let found = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (has, _))| wanted.iter().all(|(k, v)| has.get(k) == Some(v)))
            .map(|(item, _)| path(item))
            .collect();
        (found, vec![])
    }

    fn open_session(
        &self,
        _algorithm: String,
        _input: OwnedVariant,
    ) -> (OwnedVariant, OwnedObjectPath) {
        (
            OwnedVariant::try_from(Variant::from("")).unwrap(),
            path("/org/freedesktop/secrets/session/1"),
        )
    }

    fn read_alias(&self, _name: String) -> OwnedObjectPath {
        path(COLLECTION)
    }

    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        (objects, path("/"))
    }
}

struct Collection(Items);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    async fn create_item(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        mut properties: HashMap<String, OwnedVariant>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        _replace: bool,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let attributes = properties
            .remove("org.freedesktop.Secret.Item.Attributes")
            .unwrap();
        let attributes = HashMap::<String, String>::try_from(attributes).unwrap();
        let item = format!("{COLLECTION}/{}", attributes["account"].replace('-', "_"));
        self.0
            .lock()
            .unwrap()
            .insert(item.clone(), (attributes, secret.2));
        server
            .at(item.as_str(), Item(self.0.clone(), item.clone()))
            .await
            .unwrap();
        (path(&item), path("/"))
    }
}

struct Item(Items, String);

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
        let secret = self.0.lock().unwrap()[&self.1].1.clone();
        (session, vec![], secret, "text/plain".to_owned())
    }

    fn delete(&self) -> OwnedObjectPath {
        self.0.lock().unwrap().remove(&self.1);
        path("/")
    }
}

fn path(text: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(text.to_owned()).unwrap()
}

/// A private bus, the service on it and the folder they use; all gone when this drops. The bus has no service
/// folders, so nothing installed on this computer can be started on it.
struct World {
    folder: PathBuf,
    address: String,
    children: Vec<Child>,
}

impl World {
    fn start() -> Option<World> {
        let folder = std::env::temp_dir().join(format!("manor-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let config = folder.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
                 <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                folder.display()
            ),
        )
        .unwrap();
        let mut world = World {
            folder,
            address: String::new(),
            children: Vec::new(),
        };
        let mut bus = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = bus.stdout.take().unwrap();
        world.children.push(bus);
        std::io::BufReader::new(stdout)
            .read_line(&mut world.address)
            .unwrap();
        world.address = world.address.trim().to_owned();
        assert!(!world.address.is_empty(), "the private bus didn't start");
        Some(world)
    }

    /// The binary with nothing of your environment: only the private bus and folder.
    fn accounts(&self) -> Command {
        let mut command = Command::new(BINARY);
        command
            .env_clear()
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("XDG_CONFIG_HOME", &self.folder)
            .env("HOME", &self.folder);
        command
    }

    /// Runs the command line with `input` on standard input: what it printed, or what it complained of.
    fn run(&self, args: &[&str], input: &str) -> Result<String, String> {
        let mut child = self
            .accounts()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that fails early may have gone before this is written.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let done = child.wait_with_output().unwrap();
        if done.status.success() {
            Ok(String::from_utf8(done.stdout).unwrap().trim().to_owned())
        } else {
            Err(String::from_utf8(done.stderr).unwrap())
        }
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.folder.join("autark/accounts.toml")).unwrap()
    }

    /// What `credentials(id)` answers to a program called `program`.
    fn ask(&self, program: &str, id: &str) -> String {
        let copy = self.folder.join(program);
        if !copy.exists() {
            std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        }
        said_by(&copy, &self.address, id)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for child in self.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn said_by(program: &Path, address: &str, id: &str) -> String {
    let done = Command::new(program)
        .args(["--exact", "the_asker", "--nocapture"])
        .env("MANOR_TEST_BUS", address)
        .env("MANOR_TEST_ID", id)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    let answer = said
        .split_once("<<")
        .and_then(|(_, rest)| rest.split_once(">>"));
    answer
        .unwrap_or_else(|| panic!("no answer: {said}"))
        .0
        .to_owned()
}

/// Not a test of its own: what [`said_by`] runs. Does nothing unless it is told which bus to ask on.
#[test]
fn the_asker() {
    let (Ok(address), Ok(id)) = (
        std::env::var("MANOR_TEST_BUS"),
        std::env::var("MANOR_TEST_ID"),
    ) else {
        return;
    };
    async_io::block_on(async {
        let connection = zbus::connection::Builder::address(address.as_str())
            .build()
            .await
            .unwrap();
        let accounts = AccountsProxy::new(&connection).await.unwrap();
        match accounts.credentials(&id).await {
            Ok((kind, user, secret)) => println!("<<{kind}|{user}|{secret}>>"),
            Err(err) => println!("<<refused: {err}>>"),
        }
    });
}

#[test]
fn manor_accounts_are_added_listed_and_removed_and_only_the_manor_reads_them() {
    let Some(mut world) = World::start() else {
        eprintln!("skipped: no dbus-daemon to run a private bus");
        return;
    };
    let daemon = world.accounts().arg("daemon").spawn().unwrap();
    world.children.push(daemon);
    async_io::block_on(async {
        let client = zbus::connection::Builder::address(world.address.as_str())
            .build()
            .await
            .unwrap();
        let bus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
        let name = zbus::names::BusName::try_from("org.autark.Accounts1").unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !bus.name_has_owner(name.clone()).await.unwrap() {
            assert!(Instant::now() < end, "the service didn't start");
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
        let accounts = AccountsProxy::new(&client).await.unwrap();
        let listed = async || -> Vec<Account> {
            serde_json::from_str(&accounts.list().await.unwrap()).unwrap()
        };

        // Without a token there is nothing to keep, so no keyring is needed: there is none on the bus yet.
        let open = world
            .run(&["add-manor", "https://wall.example.org/"], "")
            .unwrap();
        let all = listed().await;
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[0].id.as_str(), all[0].provider.as_str(), all[0].auth),
            (open.as_str(), "manor", Auth::Anonymous)
        );
        assert_eq!(all[0].url, "https://wall.example.org");
        assert_eq!(world.ask("autark-manor", &open), "none||");
        world.run(&["remove", &open], "").unwrap();
        assert!(listed().await.is_empty());

        let items = Items::default();
        let _keyring = zbus::connection::Builder::address(world.address.as_str())
            .name("org.freedesktop.secrets")
            .serve_at("/org/freedesktop/secrets", Service(items.clone()))
            .serve_at(COLLECTION, Collection(items.clone()))
            .build()
            .await
            .unwrap();

        // With one: the token is in the keyring and nowhere else.
        let locked = world
            .run(
                &["add-manor", "https://wall.example.org:8443/wall"],
                &format!("{TOKEN}\n"),
            )
            .unwrap();
        {
            let items = items.lock().unwrap();
            let (attributes, secret) = items.values().next().unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(secret, TOKEN.as_bytes());
            assert_eq!(attributes["account"], locked);
            assert_eq!(attributes["kind"], "token");
        }
        assert!(!world.file().contains(TOKEN), "{}", world.file());
        assert!(!accounts.list().await.unwrap().contains(TOKEN));
        let line = world.run(&["list"], "").unwrap();
        assert_eq!(
            line,
            format!("{locked}\tmanor\thttps://wall.example.org:8443/wall")
        );
        // Mail takes accounts with mail servers, Contacts those with a CardDAV address: this is neither.
        let all = listed().await;
        assert_eq!(all[0].auth, Auth::Token);
        assert!(!all[0].has_mail() && all[0].imap.is_empty() && all[0].carddav.is_empty());

        assert_eq!(
            world.ask("autark-manor", &locked),
            format!("token||{TOKEN}")
        );
        for program in [
            "autark-mail",
            "autark-contacts",
            "autark-settings",
            "autark-accounts",
            "python3",
        ] {
            let answer = world.ask(program, &locked);
            assert!(answer.contains("AccessDenied"), "{program}: {answer}");
            assert!(!answer.contains(TOKEN), "{program}: {answer}");
        }

        // The manor gets the manor's accounts and no others.
        let mail = accounts
            .add_password("fastmail", "ada@example.org", "fixture-password", "")
            .await
            .unwrap();
        let answer = world.ask("autark-manor", &mail);
        assert!(answer.contains("AccessDenied"), "{answer}");
        assert_eq!(
            world.ask("autark-mail", &mail),
            "password|ada@example.org|fixture-password"
        );
        accounts.remove(&mail).await.unwrap();

        world.run(&["remove", &locked], "").unwrap();
        assert!(listed().await.is_empty());
        assert!(items.lock().unwrap().is_empty());

        // Addresses that aren't https, or that could put a secret in the file, add nothing and keep nothing.
        for address in [
            "http://wall.example.org",
            "https://ada:secret@wall.example.org",
            "https://wall.example.org/?token=secret",
        ] {
            let why = world.run(&["add-manor", address], TOKEN).unwrap_err();
            assert!(why.contains("https://"), "{why}");
            assert!(
                !why.contains("secret@") && !why.contains("=secret"),
                "{why}"
            );
        }
        assert!(listed().await.is_empty());
        assert!(items.lock().unwrap().is_empty());
    });
}

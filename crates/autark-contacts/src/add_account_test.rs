//! "Add account" opens Settings, and what is added there shows here. The test starts a copy of itself with a bus,
//! a HOME and an `autark-settings` of its own, so nothing of yours is asked or opened. It opens a window: run it in
//! the look harness's headless session (`tests/look/session.sh`), `cargo test -p autark-contacts -- --ignored`.

use std::io::BufRead;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autark_accounts::model::{self, Account};
use gtk::prelude::*;
use gtk::{gio, glib};
use zbus::object_server::SignalEmitter;

/// Set in the copy the test starts: the file the stand-in `autark-settings` writes its arguments to.
const ASKED: &str = "AUTARK_TEST_ASKED";

/// Runs test `name` again as a process with a private bus, a throwaway HOME and, first on its PATH, an
/// `autark-settings` that only writes down what it was asked.
fn in_a_world_of_its_own(name: &str) {
    use std::os::unix::fs::PermissionsExt;
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(
        runtime.starts_with("/tmp/"),
        "this test opens a window: run it in a headless session, not {runtime}"
    );
    let dir = std::env::temp_dir().join(format!("autark-contacts-add-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("home/.config")).expect("a HOME");
    let script = dir.join("autark-settings");
    std::fs::write(&script, format!("#!/bin/sh\necho \"$*\" >>\"${ASKED}\"\n"))
        .expect("the stand-in");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon");
    let mut address = String::new();
    std::io::BufReader::new(bus.stdout.take().expect("its output"))
        .read_line(&mut address)
        .expect("its address");
    let mut path = dir.clone().into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let status = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", name, "--ignored", "--nocapture"])
        .env("PATH", path)
        .env("HOME", dir.join("home"))
        .env("XDG_CONFIG_HOME", dir.join("home/.config"))
        .env("XDG_DATA_HOME", dir.join("home/.local/share"))
        .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
        // No gate to ask, rather than this machine's.
        .env("DBUS_SYSTEM_BUS_ADDRESS", address.trim())
        .env(ASKED, dir.join("asked"))
        .status();
    let _ = bus.kill();
    let _ = bus.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.expect("the copy").success(), "see the copy's output");
}

/// Runs the main loop until `done` holds, ten seconds at most.
#[track_caller]
fn until(what: &str, done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(all_under(&widget));
        child = widget.next_sibling();
    }
    found
}

fn button(root: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    all_under(root.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().is_some_and(|text| text == label))
}

fn says(root: &impl IsA<gtk::Widget>, words: &str) -> bool {
    all_under(root.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
        .any(|label| label.text().contains(words))
}

/// An accounts service with the accounts it is given; `hold` keeps a list it has read from being answered.
#[derive(Clone, Default)]
struct Fake {
    accounts: Arc<Mutex<Vec<Account>>>,
    lists: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Fake {
    async fn list(&self) -> String {
        let list = serde_json::to_string(&*self.accounts.lock().unwrap()).unwrap();
        self.lists.fetch_add(1, Ordering::SeqCst);
        while self.hold.load(Ordering::SeqCst) {
            async_io::Timer::after(Duration::from_millis(5)).await;
        }
        list
    }

    fn credentials(&self, _id: String) -> (String, String, String) {
        ("password".to_owned(), "new".to_owned(), "pw".to_owned())
    }

    #[zbus(signal)]
    async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// The user manager `run_later` asks for a scope: it says yes at once.
struct FakeSystemd;

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeSystemd {
    async fn start_transient_unit(
        &self,
        name: String,
        _mode: String,
        _properties: Vec<(String, zbus::OwnedVariant)>,
        _aux: Vec<(String, Vec<(String, zbus::OwnedVariant)>)>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        let job = zbus::OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap();
        Self::job_removed(&emitter, 1, job.as_ref(), &name, "done").await?;
        Ok(job)
    }

    #[zbus(signal)]
    async fn job_removed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        job: zbus::ObjectPath<'_>,
        unit: &str,
        result: &str,
    ) -> zbus::Result<()>;
}

fn serve(fake: &Fake) -> zbus::Connection {
    async_io::block_on(
        zbus::connection::Builder::session()
            .name("org.autark.Accounts1")
            .serve_at("/org/autark/Accounts1", fake.clone())
            .name("org.freedesktop.systemd1")
            .serve_at("/org/freedesktop/systemd1", FakeSystemd)
            .build(),
    )
    .expect("the fake accounts service")
}

fn say_changed(server: &zbus::Connection) {
    async_io::block_on(async {
        let served = server
            .object_server()
            .interface::<_, Fake>("/org/autark/Accounts1")
            .await
            .expect("the fake");
        Fake::accounts_changed(served.signal_emitter())
            .await
            .expect("the signal");
    });
}

fn application() -> gtk::Application {
    gtk::init().expect("a private display");
    let app = gtk::Application::builder()
        .application_id("org.autark.ContactsAddTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).expect("registered");
    app
}

#[test]
#[ignore = "needs a private display"]
fn add_account_opens_settings_at_accounts_and_the_account_then_shows() {
    let Some(asked) = std::env::var_os(ASKED) else {
        return in_a_world_of_its_own(
            "add_account_test::add_account_opens_settings_at_accounts_and_the_account_then_shows",
        );
    };
    let fake = Fake::default();
    let server = serve(&fake);
    let app = application();
    let contacts = crate::window::Contacts::new(&app, Arc::default());
    contacts.window.present();
    until("the button", || {
        button(&contacts.window, "Add account").is_some()
    });

    button(&contacts.window, "Add account")
        .unwrap()
        .emit_clicked();
    let asked = Path::new(&asked);
    until("Settings to be asked", || {
        std::fs::read_to_string(asked).is_ok_and(|words| words == "accounts\n")
    });

    // Added in Settings while a fetch that doesn't know of it is under way. Nothing answers at its server.
    fake.hold.store(true, Ordering::SeqCst);
    let before = fake.lists.load(Ordering::SeqCst);
    contacts.sync();
    until("the fetch", || fake.lists.load(Ordering::SeqCst) > before);
    let mut account = model::preset("generic", "new@x.org").unwrap();
    account.id = "new".to_owned();
    account.carddav = "https://127.0.0.1:1/".to_owned();
    fake.accounts.lock().unwrap().push(account);
    say_changed(&server);
    let end = Instant::now() + Duration::from_millis(300);
    until("the signal", || Instant::now() > end);
    fake.hold.store(false, Ordering::SeqCst);
    until("the account's books to be tried", || {
        says(&contacts.window, "Contacts couldn't be loaded.")
    });
}

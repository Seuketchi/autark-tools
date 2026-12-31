//! A stand-in for the accounts service and its keyring on the fake laptop (`tests/look/settings.sh`), on its private
//! session bus only: `fake_settings_accounts --private-bus` holds three made-up accounts and nothing secret. The word
//! after a dash picks another state: `expired` (Google's sign-in ran out), `locked` (the keyring is), `none` (no
//! accounts) and `waiting` (Google's browser sign-in never comes back).

#[allow(dead_code)]
#[path = "fake_settings_base.rs"]
mod base;

use autark_accounts::model::{self, Account};

struct Accounts {
    list: Vec<Account>,
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    fn list(&self) -> String {
        serde_json::to_string(&self.list).unwrap_or_else(|_| "[]".to_owned())
    }

    async fn add_oauth(&self, _provider: String) -> String {
        std::future::pending().await
    }

    fn remove(&mut self, id: String) {
        self.list.retain(|account| account.id != id);
    }
}

struct Secrets;

const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Secrets {
    fn read_alias(&self, _name: String) -> zbus::OwnedObjectPath {
        zbus::OwnedObjectPath::try_from(COLLECTION).expect("a path")
    }
}

struct Collection(bool);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        self.0
    }
}

fn accounts(state: &str) -> Vec<Account> {
    if state == "none" {
        return Vec::new();
    }
    let account = |provider: &str, email: &str, id: &str| {
        let mut account = model::preset(provider, email).expect("a provider");
        account.id = id.to_owned();
        account
    };
    let mut google = account("google", "ada@example.org", "google");
    google.sign_in_expired = state == "expired";
    let mut manor = model::manor("https://manor.example.org", true).expect("an address");
    manor.id = "manor".to_owned();
    vec![
        google,
        account("fastmail", "ada@example.net", "fastmail"),
        manor,
    ]
}

async fn serve(state: String) -> zbus::Result<()> {
    let _connection = zbus::connection::Builder::session()
        .serve_at(
            "/org/autark/Accounts1",
            Accounts {
                list: accounts(&state),
            },
        )
        .serve_at("/org/freedesktop/secrets", Secrets)
        .serve_at(COLLECTION, Collection(state == "locked"))
        .name("org.autark.Accounts1")
        .name("org.freedesktop.secrets")
        .build()
        .await?;
    std::future::pending().await
}

fn main() {
    base::private_bus_only("fake_settings_accounts");
    let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    if !session.starts_with("unix:path=/tmp/") {
        eprintln!("fake_settings_accounts: refusing to run: not on the harness's session bus");
        std::process::exit(2);
    }
    let state = std::env::args()
        .skip(1)
        .find(|argument| argument != "--private-bus")
        .unwrap_or_default();
    if let Err(error) = zbus::block_on(serve(state)) {
        eprintln!("fake_settings_accounts: {error}");
        std::process::exit(1);
    }
}

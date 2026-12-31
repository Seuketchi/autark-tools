//! The accounts service as the apps see it.

#[zbus::proxy(
    interface = "org.autark.Accounts1",
    default_service = "org.autark.Accounts1",
    default_path = "/org/autark/Accounts1"
)]
pub trait Accounts {
    /// The accounts as a JSON array (no secrets): see `model::Account`.
    fn list(&self) -> zbus::Result<String>;

    /// Signs in to a provider that uses OAuth (`google`, `outlook`) in the browser, and returns the new account's ID.
    fn add_oauth(&self, provider: &str) -> zbus::Result<String>;

    /// Adds an account that signs in with a password. `extra` is JSON with any of `name`, `login`, `imap`,
    /// `smtp` and `carddav` to override the provider's servers. Returns the ID.
    fn add_password(
        &self,
        provider: &str,
        email: &str,
        password: &str,
        extra: &str,
    ) -> zbus::Result<String>;

    /// Adds a manor account at an `https://` address, and returns its ID. The token is kept in the keyring;
    /// leave it empty for a manor that asks for none.
    fn add_manor(&self, address: &str, token: &str) -> zbus::Result<String>;

    /// An account was added, removed or signed in again, or its sign-in ran out (`sign_in_expired` in `list`). It says
    /// nothing about which: ask `list`.
    #[zbus(signal)]
    fn accounts_changed(&self) -> zbus::Result<()>;

    /// Removes an account and its secret, asking a locked keyring to unlock. If the secret can't be removed, the
    /// account stays and this fails.
    fn remove(&self, id: &str) -> zbus::Result<()>;

    /// Unlocks the keyring, showing its own password prompt if it needs one. Offer this when a call fails with
    /// a message for which `secrets::is_locked` is true. Only Autark's own apps are answered.
    fn unlock(&self) -> zbus::Result<()>;

    /// What an app signs in with: the kind (`password` or `oauth`), the name to sign in as, and the password
    /// or a fresh access token. Only Autark's own apps are answered. A manor account is answered to
    /// `autark-manor` alone, as `token` and the token or `none` and nothing, with no name either way.
    fn credentials(&self, id: &str) -> zbus::Result<(String, String, String)>;
}

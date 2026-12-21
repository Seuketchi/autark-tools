//! Handing the PIN on. After the TPM opened the disk with a PIN, the PIN goes into root's kernel keyring for a minute, so that
//! the session that starts next can unlock the user's keyring or login with it instead of asking for the same PIN again. Only
//! a TPM+PIN unlock stores anything: a recovery key or passphrase is a different secret and is never kept.
//!
//! The kernel does the keeping: a `user` key in the user keyring (`KEY_SPEC_USER_KEYRING`, root's, as this runs as root), a
//! timeout set on it, and permissions that let nobody but its owner (root) see or read it. The PIN is never put in the log.

use std::io;

use zeroize::{Zeroize, Zeroizing};

use crate::unlock::How;

/// The key's description, which is how whatever picks the PIN up asks for it.
pub const DESCRIPTION: &str = "tpm2-pin";
/// How long the key lives.
pub const SECONDS: u32 = 60;

/// A kernel key's id.
pub type Key = i32;

/// What it takes to keep a secret in a keyring, so the order of the steps can be tested without a kernel.
pub trait Keys {
    /// Adds (or updates) a `user` key in the user keyring.
    fn add(&mut self, description: &str, payload: &[u8]) -> io::Result<Key>;
    fn expire_in(&mut self, key: Key, seconds: u32) -> io::Result<()>;
    /// Lets only the owner (root) view, read and search the key; nobody can change it, and no one else sees it.
    fn lock_down(&mut self, key: Key) -> io::Result<()>;
    fn revoke(&mut self, key: Key) -> io::Result<()>;
}

/// Keeps the PIN of a TPM+PIN unlock for [`SECONDS`] and returns whether it did. Anything else stores nothing. The key is
/// never left without its timeout: if any step after adding it fails it is revoked and the error says so.
pub fn keep_pin(how: &How, keys: &mut impl Keys) -> Result<bool, String> {
    let How::TpmPin(pin) = how else {
        return Ok(false);
    };
    // The kernel's `user` key takes no empty payload, and an empty PIN is nothing to hand on.
    if pin.is_empty() {
        return Ok(false);
    }
    let mut buffer = Zeroizing::new(Vec::new());
    let key =
        store(pin, keys, &mut buffer).map_err(|error| format!("couldn't add the key: {error}"))?;
    // Timeout first: after the permissions are set the key can no longer be changed.
    if let Err(error) = keys.expire_in(key, SECONDS) {
        return Err(abandon(keys, key, "timeout", &error, false));
    }
    if let Err(error) = keys.lock_down(key) {
        return Err(abandon(keys, key, "permissions", &error, true));
    }
    Ok(true)
}

/// Adds the key with `pin` followed by a NUL as its payload, which is how systemd-ask-password stores a secret in the
/// kernel keyring and what `pam_systemd_loadkey` reads (the last NUL-separated entry). The payload is built in `buffer`,
/// which is wiped before this returns whether or not the key was added.
fn store(pin: &[u8], keys: &mut impl Keys, buffer: &mut Zeroizing<Vec<u8>>) -> io::Result<Key> {
    // Room for all of it first: growing a buffer that already holds the PIN would leave a copy behind that is never wiped.
    buffer.reserve_exact(pin.len() + 1);
    buffer.extend_from_slice(pin);
    buffer.push(0);
    let added = keys.add(DESCRIPTION, buffer);
    buffer.zeroize();
    added
}

/// A key that could not be made safe is not left behind with the PIN in it. `timeout_set` says whether the key will
/// expire by itself if it cannot be revoked.
fn abandon(
    keys: &mut impl Keys,
    key: Key,
    what: &str,
    error: &io::Error,
    timeout_set: bool,
) -> String {
    match keys.revoke(key) {
        Ok(()) => format!("couldn't set the key's {what}: {error}; the key was revoked"),
        Err(revoking) => {
            let stays = if timeout_set {
                format!("it is removed after {SECONDS} seconds anyway")
            } else {
                "it may stay until the system is shut down".to_owned()
            };
            format!(
                "couldn't set the key's {what}: {error}, and revoking it failed too: {revoking}; {stays}"
            )
        }
    }
}

/// What [`Keeper::keep`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
    /// The PIN is in the keyring now.
    Stored,
    /// An earlier volume's PIN is already there, with its timeout running: nothing was added.
    AlreadyThere,
    /// Nothing to keep (not a TPM+PIN unlock).
    Nothing,
    Failed(String),
}

/// Keeps the PIN of the first TPM+PIN unlock only. The key is locked down once stored, so adding it again (a second
/// volume with the same PIN) would fail with "permission denied"; it is already there.
#[derive(Default)]
pub struct Keeper {
    stored: bool,
}

impl Keeper {
    pub fn keep(&mut self, how: &How, keys: &mut impl Keys) -> Kept {
        if !matches!(how, How::TpmPin(pin) if !pin.is_empty()) {
            return Kept::Nothing;
        }
        if self.stored {
            return Kept::AlreadyThere;
        }
        match keep_pin(how, keys) {
            Ok(true) => {
                self.stored = true;
                Kept::Stored
            }
            Ok(false) => Kept::Nothing,
            Err(why) => Kept::Failed(why),
        }
    }
}

/// The user keyring of the user this runs as: root's, in the initramfs.
const KEY_SPEC_USER_KEYRING: libc::c_long = -4;
const KEYCTL_REVOKE: libc::c_long = 3;
const KEYCTL_SETPERM: libc::c_long = 5;
const KEYCTL_SET_TIMEOUT: libc::c_long = 15;
/// The owner may view, read and search; no one else may do anything, and not even the owner may change or link it.
const OWNER_VIEW_READ_SEARCH: libc::c_long = 0x0001_0000 | 0x0002_0000 | 0x0008_0000;

/// The real kernel keyring.
pub struct Kernel;

/// `-1` is the error; `errno` has the reason.
fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl Keys for Kernel {
    fn add(&mut self, description: &str, payload: &[u8]) -> io::Result<Key> {
        let description = std::ffi::CString::new(description)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: the type and description are NUL-terminated and the payload pointer and length describe a live slice.
        let key = unsafe {
            libc::syscall(
                libc::SYS_add_key,
                c"user".as_ptr(),
                description.as_ptr(),
                payload.as_ptr(),
                payload.len(),
                KEY_SPEC_USER_KEYRING,
            )
        };
        checked(key).map(|key| key as Key)
    }

    fn expire_in(&mut self, key: Key, seconds: u32) -> io::Result<()> {
        // SAFETY: plain integer arguments.
        checked(unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                KEYCTL_SET_TIMEOUT,
                key,
                seconds as libc::c_ulong,
            )
        })
        .map(drop)
    }

    fn lock_down(&mut self, key: Key) -> io::Result<()> {
        // SAFETY: plain integer arguments.
        checked(unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                KEYCTL_SETPERM,
                key,
                OWNER_VIEW_READ_SEARCH,
            )
        })
        .map(drop)
    }

    fn revoke(&mut self, key: Key) -> io::Result<()> {
        // SAFETY: plain integer arguments.
        checked(unsafe { libc::syscall(libc::SYS_keyctl, KEYCTL_REVOKE, key) }).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::Console;
    use crate::unlock::{Attempt, Volume, unlock};
    use zeroize::Zeroizing;

    /// A volume that answers from a script.
    #[derive(Default)]
    struct Fake {
        token: Option<Attempt>,
        pin: Option<&'static str>,
        passphrase: Option<&'static str>,
    }

    impl Volume for Fake {
        fn token(&mut self) -> Attempt {
            self.token
                .take()
                .unwrap_or(Attempt::Unavailable("no token".into()))
        }
        fn token_with_pin(&mut self, pin: &[u8]) -> Attempt {
            if Some(pin) == self.pin.map(str::as_bytes) {
                Attempt::Unlocked
            } else {
                Attempt::Wrong
            }
        }
        fn passphrase(&mut self, passphrase: &[u8]) -> Attempt {
            if Some(passphrase) == self.passphrase.map(str::as_bytes) {
                Attempt::Unlocked
            } else {
                Attempt::Wrong
            }
        }
    }

    struct Typist(Vec<&'static str>);

    impl Console for Typist {
        fn say(&mut self, _: &str) {}
        fn secret(&mut self, _: &str) -> Option<Zeroizing<Vec<u8>>> {
            (!self.0.is_empty()).then(|| Zeroizing::new(self.0.remove(0).as_bytes().to_vec()))
        }
        fn wait_for_enter(&mut self, _: &str) {}
    }

    /// A keyring that records what it was asked, in order, and can be told to fail one step.
    #[derive(Default)]
    struct Spy {
        calls: Vec<String>,
        payloads: Vec<Vec<u8>>,
        fail: Option<&'static str>,
        revoke_fails: bool,
    }

    impl Spy {
        fn step(&mut self, name: &'static str, call: String) -> io::Result<()> {
            self.calls.push(call);
            if self.fail == Some(name) {
                Err(io::Error::from_raw_os_error(libc::EDQUOT))
            } else {
                Ok(())
            }
        }
    }

    impl Keys for Spy {
        fn add(&mut self, description: &str, payload: &[u8]) -> io::Result<Key> {
            self.payloads.push(payload.to_vec());
            self.step("add", format!("add {description}"))?;
            Ok(77)
        }
        fn expire_in(&mut self, key: Key, seconds: u32) -> io::Result<()> {
            self.step("expire", format!("expire {key} {seconds}"))
        }
        fn lock_down(&mut self, key: Key) -> io::Result<()> {
            self.step("lock", format!("lock {key}"))
        }
        fn revoke(&mut self, key: Key) -> io::Result<()> {
            self.step("revoke", format!("revoke {key}"))?;
            if self.revoke_fails {
                return Err(io::Error::from_raw_os_error(libc::EACCES));
            }
            Ok(())
        }
    }

    fn unlocked_with_pin() -> How {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pin: Some("2468"),
            ..Fake::default()
        };
        unlock(&mut volume, &mut Typist(vec!["2468"]), true).unwrap()
    }

    #[test]
    fn a_tpm_and_pin_unlock_stores_the_pin_for_sixty_seconds_locked_down() {
        let how = unlocked_with_pin();
        let mut keys = Spy::default();
        assert_eq!(keep_pin(&how, &mut keys), Ok(true));
        assert_eq!(keys.payloads, [b"2468\0".to_vec()]);
        // The timeout first, then the permissions: once locked down the key can no longer be changed.
        assert_eq!(keys.calls, ["add tpm2-pin", "expire 77 60", "lock 77"]);
    }

    #[test]
    fn the_payload_is_the_pin_and_a_nul_the_way_systemd_ask_password_stores_it() {
        let mut keys = Spy::default();
        let mut buffer = Zeroizing::new(Vec::new());
        store(b"13579", &mut keys, &mut buffer).unwrap();
        assert_eq!(keys.payloads, [b"13579\0".to_vec()]);
        // pam_systemd_loadkey takes the last NUL-separated entry: that is the PIN, with nothing after it.
        let last = keys.payloads[0].split(|byte| *byte == 0).rev().nth(1);
        assert_eq!(last, Some(&b"13579"[..]));
    }

    #[test]
    fn the_buffer_that_held_the_payload_is_wiped_whether_or_not_the_key_was_added() {
        for fail in [None, Some("add")] {
            let mut keys = Spy {
                fail,
                ..Spy::default()
            };
            let mut buffer = Zeroizing::new(Vec::with_capacity(32));
            let _ = store(b"13579", &mut keys, &mut buffer);
            assert_eq!(keys.payloads, [b"13579\0".to_vec()], "it was sent");
            let capacity = buffer.capacity();
            assert!(capacity >= 6);
            // SAFETY: the buffer is still allocated, and zeroizing wrote zeros over its whole capacity.
            let whole = unsafe { std::slice::from_raw_parts(buffer.as_ptr(), capacity) };
            assert!(whole.iter().all(|byte| *byte == 0), "{whole:?}");
        }
    }

    #[test]
    fn a_recovery_key_or_passphrase_unlock_stores_nothing() {
        let mut volume = Fake {
            token: Some(Attempt::Unavailable("no TPM".into())),
            passphrase: Some("recovery"),
            ..Fake::default()
        };
        let how = unlock(&mut volume, &mut Typist(vec!["recovery"]), true).unwrap();
        let mut keys = Spy::default();
        assert_eq!(keep_pin(&how, &mut keys), Ok(false));
        assert!(keys.calls.is_empty() && keys.payloads.is_empty());
    }

    #[test]
    fn a_wrong_pin_then_the_recovery_key_stores_nothing_not_even_the_wrong_pin() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pin: Some("2468"),
            passphrase: Some("recovery"),
        };
        let how = unlock(
            &mut volume,
            &mut Typist(vec!["1", "2", "3", "recovery"]),
            true,
        )
        .unwrap();
        let mut keys = Spy::default();
        assert_eq!(keep_pin(&how, &mut keys), Ok(false));
        assert!(keys.calls.is_empty());
    }

    #[test]
    fn a_tpm_unlock_with_no_pin_has_nothing_to_store() {
        let mut volume = Fake {
            token: Some(Attempt::Unlocked),
            ..Fake::default()
        };
        let how = unlock(&mut volume, &mut Typist(vec![]), true).unwrap();
        let mut keys = Spy::default();
        assert_eq!(keep_pin(&how, &mut keys), Ok(false));
        assert!(keys.calls.is_empty());
    }

    #[test]
    fn an_empty_pin_is_not_stored() {
        let mut keys = Spy::default();
        let how = How::TpmPin(Zeroizing::new(Vec::new()));
        assert_eq!(keep_pin(&how, &mut keys), Ok(false));
        assert!(keys.calls.is_empty());
    }

    #[test]
    fn if_the_timeout_cannot_be_set_the_key_is_revoked_and_the_error_says_so() {
        let mut keys = Spy {
            fail: Some("expire"),
            ..Spy::default()
        };
        let error = keep_pin(&unlocked_with_pin(), &mut keys).unwrap_err();
        assert_eq!(keys.calls, ["add tpm2-pin", "expire 77 60", "revoke 77"]);
        assert!(
            error.contains("timeout") && error.contains("revoked"),
            "{error}"
        );
    }

    #[test]
    fn if_the_permissions_cannot_be_set_the_key_is_revoked_too() {
        let mut keys = Spy {
            fail: Some("lock"),
            ..Spy::default()
        };
        let error = keep_pin(&unlocked_with_pin(), &mut keys).unwrap_err();
        assert_eq!(
            keys.calls,
            ["add tpm2-pin", "expire 77 60", "lock 77", "revoke 77"]
        );
        assert!(error.contains("revoked"), "{error}");
    }

    #[test]
    fn if_the_key_cannot_be_added_nothing_else_is_tried() {
        let mut keys = Spy {
            fail: Some("add"),
            ..Spy::default()
        };
        let error = keep_pin(&unlocked_with_pin(), &mut keys).unwrap_err();
        assert_eq!(keys.calls, ["add tpm2-pin"]);
        assert!(!error.contains("2468"), "{error}");
    }

    #[test]
    fn a_second_tpm_and_pin_volume_does_not_add_the_key_again() {
        let mut keeper = Keeper::default();
        let mut keys = Spy::default();
        assert_eq!(keeper.keep(&unlocked_with_pin(), &mut keys), Kept::Stored);
        assert_eq!(keys.calls.len(), 3);
        assert_eq!(
            keeper.keep(&unlocked_with_pin(), &mut keys),
            Kept::AlreadyThere
        );
        assert_eq!(keys.calls.len(), 3, "no second add_key");
    }

    #[test]
    fn a_volume_opened_without_the_pin_between_two_pin_volumes_changes_nothing() {
        let mut keeper = Keeper::default();
        let mut keys = Spy::default();
        assert_eq!(keeper.keep(&How::Passphrase, &mut keys), Kept::Nothing);
        assert_eq!(keeper.keep(&How::Tpm, &mut keys), Kept::Nothing);
        assert_eq!(keeper.keep(&unlocked_with_pin(), &mut keys), Kept::Stored);
        assert_eq!(keeper.keep(&How::Passphrase, &mut keys), Kept::Nothing);
    }

    #[test]
    fn a_failed_attempt_is_tried_again_for_the_next_volume() {
        let mut keeper = Keeper::default();
        let mut keys = Spy {
            fail: Some("add"),
            ..Spy::default()
        };
        assert!(matches!(
            keeper.keep(&unlocked_with_pin(), &mut keys),
            Kept::Failed(_)
        ));
        keys.fail = None;
        assert_eq!(keeper.keep(&unlocked_with_pin(), &mut keys), Kept::Stored);
    }

    #[test]
    fn the_failure_text_is_true_about_what_happens_to_a_key_that_could_not_be_revoked() {
        // The timeout was never set: it can stay until the system shuts down.
        let mut keys = Spy {
            fail: Some("expire"),
            ..Spy::default()
        };
        keys.revoke_fails = true;
        let error = keep_pin(&unlocked_with_pin(), &mut keys).unwrap_err();
        assert!(error.contains("until the system is shut down"), "{error}");
        // The timeout is set: the key goes after the 60 seconds whatever else happened.
        let mut keys = Spy {
            fail: Some("lock"),
            ..Spy::default()
        };
        keys.revoke_fails = true;
        let error = keep_pin(&unlocked_with_pin(), &mut keys).unwrap_err();
        assert!(!error.contains("shut down"), "{error}");
        assert!(error.contains("60 seconds"), "{error}");
    }

    #[test]
    fn an_error_never_contains_the_pin() {
        for step in ["add", "expire", "lock", "revoke"] {
            let mut keys = Spy {
                fail: Some(step),
                ..Spy::default()
            };
            if let Err(error) = keep_pin(&unlocked_with_pin(), &mut keys) {
                assert!(!error.contains("2468"), "{step}: {error}");
            }
        }
    }

    /// The real kernel: add, time out, lock down and read back a key under a name of its own. Skipped where the sandbox
    /// forbids keyctl.
    #[test]
    fn the_kernel_keeps_the_payload_with_a_timeout_and_only_for_its_owner() {
        let description = format!("autark-init-test-{}", std::process::id());
        let mut kernel = Kernel;
        // The kernel lets only a *possessor* of a key change its timeout and permissions. In the initramfs there is no session
        // keyring of its own, so root's default one, which links the user keyring, makes the process a possessor. A test runs
        // under a session of its own: link the user keyring into it, which is how a login session looks.
        // SAFETY: plain integer arguments (KEYCTL_LINK, KEY_SPEC_USER_KEYRING, KEY_SPEC_SESSION_KEYRING).
        let linked = unsafe { libc::syscall(libc::SYS_keyctl, 8, -4, -3) };
        if linked < 0 {
            eprintln!("keyctl is not allowed here: {}", io::Error::last_os_error());
            return;
        }
        let key = match kernel.add(&description, b"13579") {
            Ok(key) => key,
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::ENOSYS | libc::EPERM | libc::EACCES)
                ) =>
            {
                eprintln!("keyctl is not allowed here: {error}");
                return;
            }
            Err(error) => panic!("add_key failed: {error}"),
        };
        kernel.expire_in(key, SECONDS).unwrap();
        kernel.lock_down(key).unwrap();
        let mut payload = vec![0u8; 16];
        // SAFETY: KEYCTL_READ writes at most `payload.len()` bytes into the buffer.
        let read = unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                11,
                key,
                payload.as_mut_ptr(),
                payload.len(),
            )
        };
        assert_eq!(read, 5, "the owner can still read it");
        assert_eq!(&payload[..5], b"13579");
        // KEYCTL_DESCRIBE: "type;uid;gid;perm;description"; the permissions are owner view, read and search only.
        let mut described = vec![0u8; 128];
        // SAFETY: KEYCTL_DESCRIBE writes at most `described.len()` bytes.
        let length = unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                6,
                key,
                described.as_mut_ptr(),
                described.len(),
            )
        };
        let text = String::from_utf8_lossy(&described[..length as usize - 1]).into_owned();
        assert!(text.starts_with("user;"), "{text}");
        let perm = text.split(';').nth(3).unwrap();
        assert_eq!(perm, "000b0000", "{text}");
        // Locked down, the key can't be revoked (that is the point); take it out of the keyring, which needs only the keyring.
        // SAFETY: plain integer arguments (KEYCTL_UNLINK, the key, KEY_SPEC_USER_KEYRING).
        let unlinked = unsafe { libc::syscall(libc::SYS_keyctl, 9, key, -4) };
        assert_eq!(unlinked, 0, "{}", io::Error::last_os_error());
    }
}

//! libcryptsetup, through its Rust bindings: finding which device holds a LUKS2 volume, and opening it. The TPM part is
//! libcryptsetup's own token plugin (`libcryptsetup-token-systemd-tpm2.so`, which talks to the TPM through tpm2-tss), so no
//! key material and no TPM protocol passes through this program: it hands over a PIN and gets back "opened" or an error.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Once;

use libcryptsetup_rs::consts::flags::CryptActivate;
use libcryptsetup_rs::consts::vals::EncryptionFormat;
use libcryptsetup_rs::{CryptDevice, CryptInit, LibcryptErr, set_log_callback};

use crate::cmdline::Options;
use crate::unlock::{Attempt, Volume};

const ENOANO: i32 = 55;
/// What the TPM token plugin can say when the TPM itself is the problem: no device, no such token or feature, a timeout.
const NO_TPM: [i32; 6] = [
    2,   /* ENOENT */
    19,  /* ENODEV */
    95,  /* EOPNOTSUPP */
    110, /* ETIMEDOUT */
    6,   /* ENXIO */
    5,   /* EIO */
];

/// What the TPM2 token plugin (systemd 261) returns for a PIN attempt when the TPM will not open this volume whatever is typed,
/// read from the plugin's code: EPERM is "TPM policy does not match current system state" (the PCRs changed), ENOLCK is
/// dictionary-attack lockout, EREMOTE is "key does not belong to this TPM", EADDRNOTAVAIL is a missing NV index. Typing the
/// PIN again cannot help with any of them, so the caller gives up on the TPM at once instead of saying the PIN is wrong.
const TPM_WONT: [i32; 4] = [1, 37, 66, 99];

/// What an error from `activate_by_token_pin` means. The plugin answers ENOANO to a wrong PIN; that, and anything not
/// understood, counts as a refused PIN (the safe way round: it uses one of the three tries, never more).
fn classify_pin_error(code: Option<i32>, text: String) -> Attempt {
    match code {
        Some(code) if code != ENOANO && (NO_TPM.contains(&code) || TPM_WONT.contains(&code)) => {
            Attempt::Unavailable(text)
        }
        _ => Attempt::Refused(text),
    }
}

/// The longest log line kept, in characters.
const MAX_LOG_LINE: usize = 200;

/// Sends a libcryptsetup log line to `sink` if it is worth keeping: errors and normal messages, as one short line of
/// printable text. This is where the TPM2 plugin's own explanation ("TPM policy does not match…", "dictionary attack
/// lock-out mode") reaches the log; the plugin's return value alone is only an errno. Verbose and debug levels are dropped:
/// they are the library's internals, and the debug-JSON level carries token and keyslot metadata. The PIN is never a
/// log argument anywhere in libcryptsetup or the plugin: it is handed over as a buffer only.
fn forward(level: c_int, message: &str, sink: &mut dyn FnMut(&str)) {
    if !matches!(level, 0 | 1) {
        return;
    }
    let line = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let line: String = line.chars().take(MAX_LOG_LINE).collect();
    if !line.is_empty() {
        sink(&format!("cryptsetup: {line}"));
    }
}

unsafe extern "C" fn log_callback(level: c_int, message: *const c_char, _: *mut c_void) {
    if message.is_null() {
        return;
    }
    // SAFETY: libcryptsetup passes a NUL-terminated string that lives for the call.
    let message = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    // A panic must not unwind into C.
    let _ = std::panic::catch_unwind(|| {
        forward(level, &message, &mut |line: &str| crate::debug::log(line));
    });
}

/// Once, before the first libcryptsetup call that can log.
fn install_log_callback() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| set_log_callback::<()>(Some(log_callback), None));
}

/// An opened `crypt_device`, ready to be activated by a token or a passphrase.
pub struct Luks {
    device: CryptDevice,
    /// The name under `/dev/mapper`; `None` only checks the secret without activating anything.
    name: Option<String>,
    /// `CryptActivate` bits (the type isn't `Copy`, and each call needs its own).
    flags: u32,
}

/// The UUID of the LUKS2 volume at `path`, lower case, or `None` if it isn't one or can't be read.
pub fn uuid_of(path: &Path) -> Option<String> {
    let mut device = CryptInit::init(path).ok()?;
    device
        .context_handle()
        .load::<()>(Some(EncryptionFormat::Luks2), None)
        .ok()?;
    device
        .status_handle()
        .get_uuid()
        .ok()
        .map(|uuid| uuid.to_string().to_ascii_lowercase())
}

pub fn open(path: &Path, name: Option<&str>, options: &Options) -> Result<Luks, String> {
    install_log_callback();
    let mut device =
        CryptInit::init(path).map_err(|error| format!("{}: {error}", path.display()))?;
    device
        .context_handle()
        .load::<()>(Some(EncryptionFormat::Luks2), None)
        .map_err(|error| format!("{} isn't a LUKS2 volume: {error}", path.display()))?;
    let mut flags = CryptActivate::empty();
    if options.discard {
        flags |= CryptActivate::ALLOW_DISCARDS;
    }
    if options.no_read_workqueue {
        flags |= CryptActivate::NO_READ_WORKQUEUE;
    }
    if options.no_write_workqueue {
        flags |= CryptActivate::NO_WRITE_WORKQUEUE;
    }
    Ok(Luks {
        device,
        name: name.map(str::to_owned),
        flags: flags.bits(),
    })
}

fn errno(error: &LibcryptErr) -> Option<i32> {
    match error {
        LibcryptErr::IOError(error) => error.raw_os_error(),
        _ => None,
    }
}

impl Volume for Luks {
    fn token(&mut self) -> Attempt {
        match self.device.token_handle().activate_by_token::<()>(
            self.name.as_deref(),
            None,
            None,
            CryptActivate::from_bits_truncate(self.flags),
        ) {
            Ok(_) => Attempt::Unlocked,
            Err(error) if errno(&error) == Some(ENOANO) => Attempt::NeedsPin,
            Err(error) => Attempt::Unavailable(error.to_string()),
        }
    }

    fn token_with_pin(&mut self, pin: &[u8]) -> Attempt {
        match self.device.token_handle().activate_by_token_pin::<()>(
            self.name.as_deref(),
            Some("systemd-tpm2"),
            None,
            pin,
            None,
            CryptActivate::from_bits_truncate(self.flags),
        ) {
            Ok(_) => Attempt::Unlocked,
            // The TPM isn't there, can't answer or won't open this volume: say so and fall back. Anything else counts as a
            // refused PIN.
            Err(error) => classify_pin_error(errno(&error), error.to_string()),
        }
    }

    fn passphrase(&mut self, passphrase: &[u8]) -> Attempt {
        match self.device.activate_handle().activate_by_passphrase(
            self.name.as_deref(),
            None,
            passphrase,
            CryptActivate::from_bits_truncate(self.flags),
        ) {
            Ok(_) => Attempt::Unlocked,
            // EPERM is a wrong passphrase; a busy or missing device isn't worth retyping for.
            Err(error) => match errno(&error) {
                Some(1) | None => Attempt::Wrong,
                Some(_) => Attempt::Unavailable(error.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pin_the_token_calls_wrong_is_retried() {
        // The token plugin answers ENOANO to a bad PIN: that, and what is not understood, uses one of the three tries.
        assert!(matches!(
            classify_pin_error(Some(ENOANO), "bad pin".into()),
            Attempt::Refused(_)
        ));
        assert!(matches!(
            classify_pin_error(Some(22), "invalid".into()),
            Attempt::Refused(_)
        ));
        assert!(matches!(
            classify_pin_error(None, "not an errno".into()),
            Attempt::Refused(_)
        ));
    }

    #[test]
    fn a_policy_mismatch_lockout_or_foreign_key_gives_up_on_the_tpm_at_once() {
        // EPERM: the PCR policy no longer matches (the plugin logs "TPM policy does not match current system state"); ENOLCK:
        // dictionary-attack lockout; EREMOTE: the key is not this TPM's; EADDRNOTAVAIL: its NV index is gone; EIO: no answer.
        for code in [1, 37, 66, 99, 5, 19] {
            assert!(
                matches!(
                    classify_pin_error(Some(code), format!("os error {code}")),
                    Attempt::Unavailable(_)
                ),
                "errno {code}"
            );
        }
    }

    #[test]
    fn library_log_lines_at_error_and_normal_level_are_kept_and_the_rest_are_not() {
        let line = |level, text: &str| {
            let mut got = Vec::new();
            forward(level, text, &mut |line: &str| got.push(line.to_owned()));
            got
        };
        assert_eq!(
            line(1, "TPM policy does not match current system state.\n"),
            ["cryptsetup: TPM policy does not match current system state."]
        );
        assert_eq!(line(0, "Token 0 skipped"), ["cryptsetup: Token 0 skipped"]);
        for level in [2, 3, 4, -1, 99] {
            assert!(line(level, "debug detail").is_empty(), "level {level}");
        }
        assert!(line(1, "\n").is_empty());
    }

    #[test]
    fn a_log_line_is_one_short_line_of_printable_text() {
        let mut got = Vec::new();
        forward(1, "two\nlines\x1b[31m\x00 and\ttabs", &mut |line: &str| {
            got.push(line.to_owned())
        });
        assert_eq!(got, ["cryptsetup: two lines [31m and tabs"]);
        let mut got = Vec::new();
        forward(1, &"x".repeat(1000), &mut |line: &str| {
            got.push(line.to_owned())
        });
        assert!(got[0].chars().count() <= "cryptsetup: ".len() + MAX_LOG_LINE + 1);
    }
}

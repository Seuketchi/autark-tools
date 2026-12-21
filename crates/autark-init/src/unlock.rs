//! How a volume is opened: the TPM first when the command line asks for it, and the PIN if the token wants one, then a
//! passphrase or recovery key. It is what `tpm2-device=auto` does in systemd-cryptsetup, with the same three tries, so a
//! wrong PIN can't be tried without limit against the TPM's own lockout counter. The actual libcryptsetup calls are behind
//! [`Volume`], which is what makes the order and the limits testable here.

use std::fmt;

use zeroize::Zeroizing;

use crate::console::Console;

/// A line for the log (`/dev/kmsg`), where the QEMU driver and a person with a frozen screen both look. Never a secret,
/// and never the PIN's length. The tests keep the lines instead, so they don't write to the kernel log of the machine
/// they run on.
#[cfg(not(test))]
fn note(line: &str) {
    crate::debug::log(line);
}

#[cfg(test)]
thread_local! {
    static NOTES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn note(line: &str) {
    NOTES.with(|notes| notes.borrow_mut().push(line.to_owned()));
}

pub const TRIES: u32 = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Attempt {
    Unlocked,
    /// The token needs its PIN.
    NeedsPin,
    /// The secret was refused.
    Wrong,
    /// The TPM refused the PIN; the text is what it answered (its response code, as libcryptsetup reports it), for the log.
    Refused(String),
    /// This way of opening can't work now (no TPM, no such token, the TPM is locked out); the message says why.
    Unavailable(String),
}

pub trait Volume {
    /// The TPM2 token without a PIN.
    fn token(&mut self) -> Attempt;
    fn token_with_pin(&mut self, pin: &[u8]) -> Attempt;
    fn passphrase(&mut self, passphrase: &[u8]) -> Attempt;
}

#[derive(PartialEq, Eq)]
pub enum How {
    /// The TPM released the key with no PIN.
    Tpm,
    /// The TPM released the key for this PIN, which is handed back so that whatever needs it next (the keyring) doesn't ask
    /// again. The caller owns it and it is wiped when dropped.
    TpmPin(Zeroizing<Vec<u8>>),
    /// A passphrase or recovery key opened it. No secret comes back.
    Passphrase,
}

/// `Zeroizing`'s own `Debug` prints what it holds, and a PIN must not reach a log or a panic message that way.
impl fmt::Debug for How {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            How::Tpm => f.write_str("Tpm"),
            How::TpmPin(_) => f.write_str("TpmPin(..)"),
            How::Passphrase => f.write_str("Passphrase"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nobody answered (end of input).
    NoAnswer,
    TooManyTries,
    /// Opening failed for a reason typing again won't fix.
    Device(String),
}

pub fn unlock(
    volume: &mut impl Volume,
    console: &mut impl Console,
    tpm2: bool,
) -> Result<How, Failure> {
    if tpm2 {
        let why = match volume.token() {
            Attempt::Unlocked => return Ok(How::Tpm),
            Attempt::NeedsPin => match ask_pin(volume, console)? {
                Ok(pin) => return Ok(How::TpmPin(pin)),
                Err(why) => why,
            },
            Attempt::Wrong | Attempt::Refused(_) => "the boot state may have changed".to_owned(),
            Attempt::Unavailable(why) => why,
        };
        tpm_did_not_unlock(console, &why);
    }
    for _ in 0..TRIES {
        note("prompting for passphrase");
        let Some(secret) = console.secret("Passphrase or recovery key: ") else {
            return Err(Failure::NoAnswer);
        };
        match volume.passphrase(&secret) {
            Attempt::Unlocked => return Ok(How::Passphrase),
            Attempt::Wrong | Attempt::Refused(_) | Attempt::NeedsPin => {
                console.say("That isn't right.")
            }
            Attempt::Unavailable(why) => return Err(Failure::Device(why)),
        }
    }
    Err(Failure::TooManyTries)
}

/// Says that the recovery prompt is next because the TPM did not open the disk, and logs why (the TPM's response code when
/// it gave one). The splash keeps this message over the prompt, so it is on the screen when the box comes up.
fn tpm_did_not_unlock(console: &mut impl Console, why: &str) {
    note(&format!("the TPM did not unlock this boot: {why}"));
    console.notice(&format!(
        "The TPM did not unlock this boot ({why}).\nUse the passphrase or the recovery key instead."
    ));
}

/// Up to [`TRIES`] PINs: the one the TPM accepted, or why it gave up on the TPM (to fall back to the passphrase).
fn ask_pin(
    volume: &mut impl Volume,
    console: &mut impl Console,
) -> Result<Result<Zeroizing<Vec<u8>>, String>, Failure> {
    for _ in 0..TRIES {
        note("prompting for pin");
        let Some(pin): Option<Zeroizing<Vec<u8>>> = console.secret("TPM PIN: ") else {
            return Err(Failure::NoAnswer);
        };
        match volume.token_with_pin(&pin) {
            Attempt::Unlocked => return Ok(Ok(pin)),
            Attempt::Wrong => {
                note("the TPM refused the PIN");
                console.say("That PIN isn't right.");
            }
            Attempt::Refused(code) => {
                note(&format!("the TPM refused the PIN: {code}"));
                console.say("That PIN isn't right.");
            }
            Attempt::NeedsPin => console.say("That PIN isn't right."),
            Attempt::Unavailable(why) => return Ok(Err(why)),
        }
    }
    Ok(Err("the PIN was refused three times".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A volume that answers from a script, and remembers what it was asked.
    #[derive(Default)]
    struct Fake {
        token: Option<Attempt>,
        pins: Vec<(&'static str, Attempt)>,
        passphrases: Vec<(&'static str, Attempt)>,
        asked: Vec<String>,
    }

    impl Fake {
        fn answer(list: &mut Vec<(&'static str, Attempt)>, given: &[u8]) -> Attempt {
            let given = String::from_utf8_lossy(given).into_owned();
            match list.iter().position(|(secret, _)| *secret == given) {
                Some(at) => list.remove(at).1,
                None => Attempt::Wrong,
            }
        }
    }

    impl Volume for Fake {
        fn token(&mut self) -> Attempt {
            self.asked.push("token".into());
            self.token
                .take()
                .unwrap_or(Attempt::Unavailable("no token".into()))
        }
        fn token_with_pin(&mut self, pin: &[u8]) -> Attempt {
            self.asked
                .push(format!("pin {}", String::from_utf8_lossy(pin)));
            Self::answer(&mut self.pins, pin)
        }
        fn passphrase(&mut self, passphrase: &[u8]) -> Attempt {
            self.asked.push(format!(
                "passphrase {}",
                String::from_utf8_lossy(passphrase)
            ));
            Self::answer(&mut self.passphrases, passphrase)
        }
    }

    /// A console that types what it's told, and keeps what was said.
    struct Typist {
        typed: Vec<&'static str>,
        said: Vec<String>,
        prompts: Vec<String>,
        /// The log as it stood, and the last thing said, each time a secret was asked for.
        log_at_prompt: Vec<Vec<String>>,
        said_at_prompt: Vec<Option<String>>,
        /// What was said as a notice (the kind a screen keeps over the next prompt).
        notices: Vec<String>,
    }

    fn logged() -> Vec<String> {
        NOTES.with(|notes| notes.borrow().clone())
    }

    impl Typist {
        fn new(typed: &[&'static str]) -> Self {
            Self {
                typed: typed.iter().rev().copied().collect(),
                said: Vec::new(),
                prompts: Vec::new(),
                log_at_prompt: Vec::new(),
                said_at_prompt: Vec::new(),
                notices: Vec::new(),
            }
        }
    }

    impl Console for Typist {
        fn say(&mut self, text: &str) {
            self.said.push(text.to_owned());
        }
        fn notice(&mut self, text: &str) {
            self.notices.push(text.to_owned());
            self.said.push(text.to_owned());
        }
        fn secret(&mut self, prompt: &str) -> Option<Zeroizing<Vec<u8>>> {
            self.prompts.push(prompt.to_owned());
            self.log_at_prompt.push(logged());
            self.said_at_prompt.push(self.said.last().cloned());
            self.typed
                .pop()
                .map(|text| Zeroizing::new(text.as_bytes().to_vec()))
        }
        fn wait_for_enter(&mut self, _: &str) {}
    }

    #[test]
    fn the_tpm_alone_opens_it_without_asking_anything() {
        let mut volume = Fake {
            token: Some(Attempt::Unlocked),
            ..Fake::default()
        };
        let mut console = Typist::new(&[]);
        assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Tpm));
        assert!(console.prompts.is_empty());
    }

    #[test]
    fn the_pin_opens_it() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![("1234", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["1234"]);
        assert_eq!(
            unlock(&mut volume, &mut console, true),
            Ok(How::TpmPin(Zeroizing::new(b"1234".to_vec())))
        );
        assert_eq!(console.prompts, ["TPM PIN: "]);
    }

    #[test]
    fn a_wrong_pin_can_be_retried_but_only_three_times() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            passphrases: vec![("correct horse", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["1", "2", "3", "correct horse"]);
        assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Passphrase));
        // Three PINs reached the TPM, no more: its lockout counter is the thing being protected.
        assert_eq!(
            volume
                .asked
                .iter()
                .filter(|asked| asked.starts_with("pin "))
                .count(),
            3
        );
        assert!(console.said.iter().any(|said| said.contains("passphrase")));
    }

    #[test]
    fn the_second_pin_can_be_right() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![("5678", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["0000", "5678"]);
        assert_eq!(
            unlock(&mut volume, &mut console, true),
            Ok(How::TpmPin(Zeroizing::new(b"5678".to_vec())))
        );
    }

    #[test]
    fn no_tpm_goes_straight_to_the_passphrase_with_a_reason() {
        let mut volume = Fake {
            token: Some(Attempt::Unavailable("no TPM found".into())),
            passphrases: vec![("secret", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["secret"]);
        assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Passphrase));
        assert!(
            console
                .said
                .iter()
                .any(|said| said.contains("no TPM found"))
        );
    }

    #[test]
    fn a_locked_out_tpm_during_the_pin_falls_back_without_more_tries() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![("1", Attempt::Unavailable("locked out".into()))],
            passphrases: vec![("secret", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["1", "secret"]);
        assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Passphrase));
        assert_eq!(
            volume
                .asked
                .iter()
                .filter(|asked| asked.starts_with("pin "))
                .count(),
            1
        );
    }

    #[test]
    fn without_tpm2_in_the_options_the_token_is_never_tried() {
        let mut volume = Fake {
            passphrases: vec![("secret", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["secret"]);
        assert_eq!(
            unlock(&mut volume, &mut console, false),
            Ok(How::Passphrase)
        );
        assert!(!volume.asked.iter().any(|asked| asked == "token"));
    }

    #[test]
    fn three_wrong_passphrases_give_up() {
        let mut volume = Fake::default();
        let mut console = Typist::new(&["a", "b", "c", "d"]);
        assert_eq!(
            unlock(&mut volume, &mut console, false),
            Err(Failure::TooManyTries)
        );
        assert_eq!(volume.asked.len(), 3);
    }

    #[test]
    fn nobody_answering_stops_it() {
        let mut volume = Fake::default();
        let mut console = Typist::new(&[]);
        assert_eq!(
            unlock(&mut volume, &mut console, false),
            Err(Failure::NoAnswer)
        );
    }

    #[test]
    fn a_device_failure_is_not_retried() {
        let mut volume = Fake {
            passphrases: vec![("x", Attempt::Unavailable("I/O error".into()))],
            ..Fake::default()
        };
        let mut console = Typist::new(&["x", "y"]);
        assert_eq!(
            unlock(&mut volume, &mut console, false),
            Err(Failure::Device("I/O error".into()))
        );
        assert_eq!(volume.asked.len(), 1);
    }

    #[test]
    fn the_pin_comes_back_with_the_result_and_the_other_ways_return_no_secret() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![("2468", Attempt::Unlocked)],
            ..Fake::default()
        };
        let Ok(How::TpmPin(pin)) = unlock(&mut volume, &mut Typist::new(&["2468"]), true) else {
            panic!("the PIN should come back");
        };
        assert_eq!(&pin[..], b"2468");

        let mut volume = Fake {
            token: Some(Attempt::Unlocked),
            ..Fake::default()
        };
        assert_eq!(
            unlock(&mut volume, &mut Typist::new(&[]), true),
            Ok(How::Tpm)
        );
        let mut volume = Fake {
            token: Some(Attempt::Unavailable("no TPM".into())),
            passphrases: vec![("recovery", Attempt::Unlocked)],
            ..Fake::default()
        };
        assert_eq!(
            unlock(&mut volume, &mut Typist::new(&["recovery"]), true),
            Ok(How::Passphrase)
        );
    }

    #[test]
    fn a_pin_never_shows_in_debug_output() {
        let how = How::TpmPin(Zeroizing::new(b"4321".to_vec()));
        let text = format!("{how:?}");
        assert!(!text.contains("4321") && !text.contains("52"), "{text}");
    }

    /// A USB keyboard reaches init as the bytes the kernel's keyboard layer sends the console. This feeds those through the
    /// splash's own reader, `read_from`, and from there into the unlock.
    struct Keyboard {
        splash: crate::splash::console::SplashConsole,
        bytes: std::io::Cursor<Vec<u8>>,
    }

    /// A screen that shows nothing.
    struct Dark;

    impl crate::splash::console::Screen for Dark {
        fn size(&self) -> (usize, usize) {
            (64, 48)
        }
        fn present(&mut self, _: &crate::splash::canvas::Canvas) {}
    }

    impl Console for Keyboard {
        fn say(&mut self, _: &str) {}
        fn secret(&mut self, _: &str) -> Option<Zeroizing<Vec<u8>>> {
            self.splash
                .read_from(&mut self.bytes)
                .map(|entry| entry.into_secret())
        }
        fn wait_for_enter(&mut self, _: &str) {}
    }

    #[test]
    fn a_pin_typed_on_a_usb_keyboard_reaches_the_tpm_unchanged() {
        // "7", "x", a mistake and Backspace, an arrow key (ESC [ A), a shifted "Z", "9", then Return as a USB keyboard's CR.
        let typed = b"7xz\x7f\x1b[AZ9\r".to_vec();
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![("7xZ9", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut keyboard = Keyboard {
            splash: crate::splash::console::SplashConsole::with_screen(Dark).unwrap(),
            bytes: std::io::Cursor::new(typed),
        };
        let Ok(How::TpmPin(pin)) = unlock(&mut volume, &mut keyboard, true) else {
            panic!("the TPM should have been given the PIN");
        };
        assert_eq!(&pin[..], b"7xZ9");
    }

    #[test]
    fn the_log_says_what_is_being_asked_just_before_each_prompt() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            passphrases: vec![("recovery", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["1", "2", "3", "recovery"]);
        assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Passphrase));
        let last = |at: usize| console.log_at_prompt[at].last().cloned().unwrap();
        assert_eq!(last(0), "prompting for pin");
        assert_eq!(last(2), "prompting for pin");
        assert_eq!(last(3), "prompting for passphrase");
    }

    #[test]
    fn a_refused_pin_is_logged_with_the_tpms_answer_and_never_the_pin() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            pins: vec![
                ("8642", Attempt::Refused("No anode (os error 55)".into())),
                ("9753", Attempt::Wrong),
            ],
            passphrases: vec![("recovery", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["8642", "9753", "1357", "recovery"]);
        let _ = unlock(&mut volume, &mut console, true);
        let log = logged();
        assert!(
            log.iter()
                .any(|line| line == "the TPM refused the PIN: No anode (os error 55)"),
            "{log:?}"
        );
        assert!(
            log.iter().any(|line| line == "the TPM refused the PIN"),
            "{log:?}"
        );
        for pin in ["8642", "9753", "1357", "recovery"] {
            assert!(
                !log.iter().any(|line| line.contains(pin)),
                "{pin} was logged: {log:?}"
            );
        }
    }

    #[test]
    fn when_the_tpm_does_not_unlock_the_screen_says_so_before_the_recovery_prompt_and_the_log_has_the_code()
     {
        for token in [
            Attempt::Wrong,
            Attempt::Unavailable("Operation not permitted (os error 1)".into()),
            Attempt::Unavailable("No locks available (os error 37)".into()),
        ] {
            let code = match &token {
                Attempt::Unavailable(why) => Some(why.clone()),
                _ => None,
            };
            let mut volume = Fake {
                token: Some(token),
                passphrases: vec![("recovery", Attempt::Unlocked)],
                ..Fake::default()
            };
            let mut console = Typist::new(&["recovery"]);
            assert_eq!(unlock(&mut volume, &mut console, true), Ok(How::Passphrase));
            let said = console.said_at_prompt[0].clone().unwrap();
            assert!(said.contains("The TPM did not unlock this boot"), "{said}");
            assert!(said.contains("recovery key"), "{said}");
            assert_eq!(
                console.notices,
                std::slice::from_ref(&said),
                "said as a notice"
            );
            if let Some(code) = code {
                assert!(said.contains(&code), "{said}");
                assert!(logged().iter().any(|line| line.contains(&code)));
            }
        }
    }

    #[test]
    fn three_refused_pins_also_say_the_tpm_did_not_unlock() {
        let mut volume = Fake {
            token: Some(Attempt::NeedsPin),
            passphrases: vec![("recovery", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["1", "2", "3", "recovery"]);
        let _ = unlock(&mut volume, &mut console, true);
        let said = console.said_at_prompt[3].clone().unwrap();
        assert!(said.contains("The TPM did not unlock this boot"), "{said}");
    }

    #[test]
    fn a_boot_without_tpm2_says_nothing_about_the_tpm() {
        let mut volume = Fake {
            passphrases: vec![("secret", Attempt::Unlocked)],
            ..Fake::default()
        };
        let mut console = Typist::new(&["secret"]);
        let _ = unlock(&mut volume, &mut console, false);
        assert!(console.said.is_empty());
    }
}

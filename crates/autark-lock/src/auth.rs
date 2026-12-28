//! Password checks through PAM, on a thread of their own so the lock screen keeps drawing.

use pam_client::conv_mock::Conversation;
use pam_client::{Context, Flag};
use zeroize::Zeroizing;

use crate::nap::{Nap, Slept};

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The password is the user's.
    Right,
    /// PAM says it isn't.
    Wrong,
    /// It was the user's, but the laptop slept before that was known: whoever woke it up may be someone else.
    Slept,
    /// PAM itself failed (a module missing or broken, an expired account): the password was never really checked.
    Broken,
}

/// The verdict for a PAM error code: only "not authenticated" answers count as a wrong password.
pub fn verdict(code: pam_client::ErrorCode) -> Verdict {
    use pam_client::ErrorCode;
    match code {
        ErrorCode::AUTH_ERR
        | ErrorCode::USER_UNKNOWN
        | ErrorCode::MAXTRIES
        | ErrorCode::CRED_INSUFFICIENT => Verdict::Wrong,
        _ => Verdict::Broken,
    }
}

/// Whether `password` is `user`'s, according to the PAM service.
pub async fn check(service: String, user: String, password: Zeroizing<String>) -> Verdict {
    awake(crate::nap::slept(), move |nap| {
        let result = (|| -> Result<(), pam_client::Error> {
            let conversation = Conversation::with_credentials(user.as_str(), password.as_str());
            let mut context = Context::new(&service, Some(&user), conversation)?;
            context.authenticate(Flag::NONE)?;
            context.acct_mgmt(Flag::NONE)?;
            if nap.taken() {
                return Ok(());
            }
            // Opening a session is what lets pam_oo7 unlock the keyring with the password it kept from authenticating
            // (the password vault). The screen unlocks either way: a failure here is only said.
            match context.open_session(Flag::NONE) {
                Ok(session) => drop(session),
                Err(err) => eprintln!("lock: session: {err}"),
            }
            Ok(())
        })();
        if let Err(err) = &result {
            eprintln!("lock: {err}");
        }
        match result {
            Ok(()) => Verdict::Right,
            Err(err) => verdict(err.code()),
        }
    })
    .await
}

/// What `check` finds, on a thread of its own. A right password is only `Slept` if the laptop slept meanwhile, up to
/// the moment the lock screen hears of it.
async fn awake(slept: Slept, check: impl FnOnce(&Nap) -> Verdict + Send + 'static) -> Verdict {
    let nap = Nap::since_now(slept);
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn({
        let nap = nap.clone();
        move || {
            let _ = sender.send_blocking(check(&nap));
        }
    });
    match receiver.recv().await {
        Ok(Verdict::Right) if nap.taken() => Verdict::Slept,
        Ok(verdict) => verdict,
        Err(_) => Verdict::Broken,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nap::tests::Laptop;
    use pam_client::ErrorCode;
    use std::time::Duration;

    #[test]
    fn a_right_password_does_not_count_once_the_laptop_has_slept() {
        gtk::glib::MainContext::new().block_on(async {
            for (found, after_sleep) in [
                (Verdict::Right, Verdict::Slept),
                (Verdict::Wrong, Verdict::Wrong),
                (Verdict::Broken, Verdict::Broken),
            ] {
                let laptop = Laptop::default();
                assert_eq!(awake(laptop.slept(), move |_| found).await, found);
                let sleeper = laptop.clone();
                let verdict = awake(laptop.slept(), move |nap| {
                    assert!(!nap.taken());
                    sleeper.sleep(Duration::from_secs(60));
                    // So that the keyring isn't unlocked either.
                    assert!(nap.taken());
                    found
                });
                assert_eq!(verdict.await, after_sleep);
            }
        });
    }

    #[test]
    fn a_verdict_that_waited_through_a_sleep_does_not_count() {
        gtk::glib::MainContext::new().block_on(async {
            let laptop = Laptop::default();
            let (go, wait) = std::sync::mpsc::channel();
            let mut verdict = std::pin::pin!(awake(laptop.slept(), move |_| {
                wait.recv().unwrap();
                Verdict::Right
            }));
            assert!(futures_util::poll!(&mut verdict).is_pending());
            // The check is over well before the laptop sleeps, but the lock screen hasn't got to it yet.
            go.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            laptop.sleep(Duration::from_secs(60));
            assert_eq!(verdict.await, Verdict::Slept);
        });
    }

    #[test]
    fn only_a_refused_password_reads_as_a_wrong_one() {
        assert_eq!(verdict(ErrorCode::AUTH_ERR), Verdict::Wrong);
        assert_eq!(verdict(ErrorCode::USER_UNKNOWN), Verdict::Wrong);
        assert_eq!(verdict(ErrorCode::SERVICE_ERR), Verdict::Broken);
        assert_eq!(verdict(ErrorCode::SYSTEM_ERR), Verdict::Broken);
        assert_eq!(verdict(ErrorCode::ACCT_EXPIRED), Verdict::Broken);
        assert_eq!(verdict(ErrorCode::OPEN_ERR), Verdict::Broken);
    }
}

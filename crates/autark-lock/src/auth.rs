//! Password checks through PAM, on a thread of their own so the lock screen keeps drawing.

use pam_client::conv_mock::Conversation;
use pam_client::{Context, Flag};
use zeroize::Zeroizing;

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The password is the user's.
    Right,
    /// PAM says it isn't.
    Wrong,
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
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = (|| -> Result<(), pam_client::Error> {
            let conversation = Conversation::with_credentials(user.as_str(), password.as_str());
            let mut context = Context::new(&service, Some(&user), conversation)?;
            context.authenticate(Flag::NONE)?;
            context.acct_mgmt(Flag::NONE)?;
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
        let _ = sender.send_blocking(match result {
            Ok(()) => Verdict::Right,
            Err(err) => verdict(err.code()),
        });
    });
    receiver.recv().await.unwrap_or(Verdict::Broken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pam_client::ErrorCode;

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

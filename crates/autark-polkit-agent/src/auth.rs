//! One authentication, from first question to an answer for polkitd: the helper is run, what it asks goes to the
//! person, and a wrong password starts it again until the person gets it right or cancels. It blocks, so a front end
//! runs it on a thread of its own.

use zeroize::Zeroizing;

use crate::helper::{Cancel, Conversation, Helper, Said};

/// How an authentication ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The helper said SUCCESS: it has told polkitd already.
    Authenticated,
    /// The person cancelled.
    Cancelled,
    /// polkitd withdrew it (the program that asked went away), or the agent is going.
    Withdrawn,
    /// The helper couldn't be run or didn't follow its protocol.
    Failed(String),
}

/// Why the helper starts again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// The helper said FAILURE: a wrong password, most likely.
    Failed,
    /// The answer was never sent: it had a line break or a NUL in it, or was too long for the helper.
    Refused,
}

/// What an authentication needs of a front end. It is called from the authentication's own thread.
pub trait Ui {
    /// Asks the person `prompt`; `echo` says whether the answer may be shown as it is typed. None: they cancelled,
    /// or the authentication was withdrawn.
    fn ask(&mut self, prompt: &str, echo: bool) -> Option<Zeroizing<String>>;
    /// Something PAM says along the way; `error` for an error.
    fn say(&mut self, text: &str, error: bool);
    /// The last try is over, for `why`, and the helper starts again.
    fn retry(&mut self, why: Retry);
}

/// Authenticates `user` for polkitd's `cookie` through `helper`, asking through `ui`, until it succeeds, the person
/// cancels or `cancel` is cancelled.
pub fn authenticate(
    helper: &Helper,
    user: &str,
    cookie: &str,
    ui: &mut dyn Ui,
    cancel: &Cancel,
) -> Outcome {
    loop {
        if cancel.is_cancelled() {
            return Outcome::Withdrawn;
        }
        let mut conversation = match Conversation::start(helper, user, cookie, cancel) {
            Ok(conversation) => conversation,
            Err(_) if cancel.is_cancelled() => return Outcome::Withdrawn,
            Err(error) => {
                return Outcome::Failed(format!(
                    "polkit's helper {}: {error}",
                    helper.path.display()
                ));
            }
        };
        let mut asked = false;
        let mut why = Retry::Failed;
        loop {
            match conversation.read() {
                Ok(Some(Said::Ask { prompt, echo })) => {
                    asked = true;
                    let Some(answer) = ui.ask(&prompt, echo) else {
                        // Dropping the conversation ends the helper, which never got an answer.
                        return if cancel.is_cancelled() {
                            Outcome::Withdrawn
                        } else {
                            Outcome::Cancelled
                        };
                    };
                    if let Err(error) = conversation.answer(&answer) {
                        // An answer the helper would misread, or the helper went: either way this try is over.
                        if error.kind() == std::io::ErrorKind::InvalidInput {
                            why = Retry::Refused;
                        }
                        break;
                    }
                }
                Ok(Some(Said::Info(text))) => ui.say(&text, false),
                Ok(Some(Said::Error(text))) => ui.say(&text, true),
                Ok(Some(Said::Success)) => return Outcome::Authenticated,
                Ok(Some(Said::Failure)) | Ok(None) => break,
                Err(_) if cancel.is_cancelled() => return Outcome::Withdrawn,
                Err(error) => {
                    return Outcome::Failed(format!("polkit's helper: {error}"));
                }
            }
        }
        drop(conversation);
        if cancel.is_cancelled() {
            return Outcome::Withdrawn;
        }
        if !asked {
            // A helper that fails before asking anything would fail the same way again, for ever.
            return Outcome::Failed(
                "polkit's helper gave up without asking for a password".to_owned(),
            );
        }
        ui.retry(why);
    }
}

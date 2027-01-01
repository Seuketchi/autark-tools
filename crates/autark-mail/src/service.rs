//! `org.autark.Mail1`: mail for the Island and scripts, served by the app or by `autark-mail daemon`. Reading and sending are open
//! to the session: the session is yours.

use autark_pim::mime::{Address, Outgoing};
use serde_json::json;

use crate::{backend, drafts, logic};

pub const PATH: &str = "/org/autark/Mail1";

pub struct Service;

fn failed(why: String) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(why)
}

fn account(id: &str) -> zbus::fdo::Result<autark_accounts::model::Account> {
    backend::accounts()
        .map_err(failed)?
        .into_iter()
        .find(|account| account.id == id)
        .ok_or_else(|| failed(format!("no mail account called “{id}”")))
}

/// Why `Send` didn't send, or can't say whether it did. `Failed` is the bus's usual error; `MayHaveGone` has a name of
/// its own, so no caller takes it for a message that stayed and sends it again.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org")]
enum SendError {
    #[zbus(name = "freedesktop.DBus.Error.Failed")]
    Failed(String),
    #[zbus(name = "autark.Mail1.Error.MayHaveGone")]
    MayHaveGone(String),
}

impl SendError {
    fn of(why: String) -> Self {
        if logic::may_have_gone(&why) {
            Self::MayHaveGone(why)
        } else {
            Self::Failed(why)
        }
    }
}

impl From<zbus::fdo::Error> for SendError {
    fn from(err: zbus::fdo::Error) -> Self {
        let why = zbus::DBusError::description(&err).unwrap_or_default();
        Self::Failed(why.to_owned())
    }
}

/// Who `Send`'s To and Cc lines name. Every entry goes with the message or none does: one that is no address is named,
/// never left out.
fn people(to: &str, cc: &str) -> Result<(Vec<Address>, Vec<Address>), String> {
    let line = |line: &str, name: &str| {
        drafts::recipients(line).map_err(|bad| format!("“{bad}” in {name} isn't an address."))
    };
    let (to, cc) = (line(to, "To")?, line(cc, "Cc")?);
    if to.is_empty() {
        return Err("add someone to send it to".to_owned());
    }
    Ok((to, cc))
}

#[zbus::interface(name = "org.autark.Mail1")]
impl Service {
    /// The mail accounts, as JSON: `[{"id","name","email"}]`.
    async fn accounts(&self) -> zbus::fdo::Result<String> {
        let list = blocking::unblock(backend::accounts).await.map_err(failed)?;
        Ok(json!(list.iter().map(|account| json!({ "id": account.id, "name": account.name, "email": account.email })).collect::<Vec<_>>()).to_string())
    }

    /// The newest `count` messages in a folder (`INBOX`), newest first, as JSON:
    /// `[{"uid","from","subject","date","unread"}]`.
    async fn recent(
        &self,
        account: String,
        folder: String,
        count: u32,
    ) -> zbus::fdo::Result<String> {
        let account = account_by(&account).await?;
        let folder = if folder.trim().is_empty() {
            "INBOX".to_owned()
        } else {
            folder
        };
        let today = chrono::Local::now().date_naive();
        let list = blocking::unblock(move || {
            backend::summaries(&account, &folder, count.clamp(1, 100) as usize)
        })
        .await
        .map_err(failed)?;
        Ok(json!(list.iter().map(|m| json!({ "uid": m.uid, "from": m.from, "subject": m.subject, "date": logic::short_date(&m.date, today, autark_common::hours::twelve()), "unread": !m.is_seen() })).collect::<Vec<_>>()).to_string())
    }

    /// One message as JSON: `{"from","to","subject","date","text","attachments"}`. The text is cut at 8 KB.
    /// Reading marks it read.
    async fn read(&self, account: String, folder: String, uid: u32) -> zbus::fdo::Result<String> {
        let account = account_by(&account).await?;
        let folder = if folder.trim().is_empty() {
            "INBOX".to_owned()
        } else {
            folder
        };
        let message = blocking::unblock(move || backend::read(&account, &folder, uid))
            .await
            .map_err(failed)?;
        Ok(message_json(&message))
    }

    /// The same as `Read`, but the message stays unread: for a caller that looks without changing anything.
    async fn peek(&self, account: String, folder: String, uid: u32) -> zbus::fdo::Result<String> {
        let account = account_by(&account).await?;
        let folder = if folder.trim().is_empty() {
            "INBOX".to_owned()
        } else {
            folder
        };
        let message = blocking::unblock(move || backend::peek(&account, &folder, uid))
            .await
            .map_err(failed)?;
        Ok(message_json(&message))
    }

    /// Sends a plain-text message from `account`. `to` and `cc` are address lists such as `a@x.org, b@y.org`. The error
    /// `org.autark.Mail1.Error.MayHaveGone` means it may have gone: look before sending it again.
    async fn send(
        &self,
        account: String,
        to: String,
        cc: String,
        subject: String,
        body: String,
    ) -> Result<(), SendError> {
        let account = account_by(&account).await?;
        let (to, cc) = people(&to, &cc).map_err(SendError::Failed)?;
        let message = Outgoing {
            from: Address {
                name: String::new(),
                email: account.email.clone(),
            },
            to,
            cc,
            subject,
            text: body,
            message_id: logic::message_id(&crate::compose::new_id(), &account.email),
            ..Default::default()
        };
        // Once it has gone it is a success, even with no copy filed in Sent: a failure would invite a second send.
        let sent = blocking::unblock(move || backend::send(&account, message))
            .await
            .map_err(SendError::of)?;
        if let logic::Sent::NoCopy(why) = sent {
            eprintln!("mail: sent, but no copy was put in Sent: {why}");
        }
        Ok(())
    }
}

async fn account_by(id: &str) -> zbus::fdo::Result<autark_accounts::model::Account> {
    let id = id.to_owned();
    blocking::unblock(move || account(&id)).await
}

fn message_json(message: &autark_pim::mime::Message) -> String {
    let mut text = logic::body_text(message);
    if text.len() > 8 * 1024 {
        let mut end = 8 * 1024;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n(the message goes on)");
    }
    let names = |list: &[Address]| {
        list.iter()
            .map(|a| {
                if a.name.is_empty() {
                    a.email.clone()
                } else {
                    format!("{} <{}>", a.name, a.email)
                }
            })
            .collect::<Vec<_>>()
    };
    json!({ "from": names(&message.from), "to": names(&message.to), "subject": message.subject, "date": message.date, "text": text, "attachments": message.attachments.iter().map(|a| a.name.clone()).collect::<Vec<_>>() }).to_string()
}

#[cfg(test)]
mod tests {
    use zbus::DBusError;

    use super::*;

    #[test]
    fn every_entry_of_to_and_cc_goes_or_is_named() {
        let (to, cc) = people("a@x.org, Bo <b@x.org>", "c@x.org").unwrap();
        let emails: Vec<&str> = to.iter().chain(&cc).map(|a| a.email.as_str()).collect();
        assert_eq!(emails, ["a@x.org", "b@x.org", "c@x.org"]);
        for (to, cc, said) in [
            ("a@x.org, bob", "", "“bob” in To isn't an address."),
            (
                "a@x.org",
                "carol, d@x.org",
                "“carol” in Cc isn't an address.",
            ),
            ("", "c@x.org", "add someone to send it to"),
        ] {
            assert_eq!(people(to, cc).unwrap_err(), said, "{to:?} {cc:?}");
        }
    }

    #[test]
    fn a_send_that_may_have_gone_has_an_error_of_its_own() {
        let unsure = format!("Google: {} (eof)", autark_pim::smtp::MAY_HAVE_GONE);
        let name = |why: &str| SendError::of(why.to_owned()).name().to_string();
        assert_eq!(name(&unsure), "org.autark.Mail1.Error.MayHaveGone");
        let refused = "Google: the server said: 554 spam";
        assert_eq!(name(refused), "org.freedesktop.DBus.Error.Failed");
    }
}

//! The two things the helper says. Nothing else: a network that needs no sign-in is never mentioned.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A sign-in is needed and no throwaway browser exists to show it in. The address is in the text.
    NeedsSignIn { ssid: Option<String>, url: String },
    /// The sign-in is done.
    Connected { ssid: Option<String> },
}

fn network(ssid: &Option<String>) -> String {
    ssid.as_deref()
        .map_or_else(|| "this network".to_owned(), |ssid| format!("“{ssid}”"))
}

/// `text` made safe for a notification body, which is Pango markup: `&`, `<` and `>` would otherwise be read as markup,
/// and an address from the network could add its own tags.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Summary and body. The body is markup (see [`escape`]); the summary is plain text.
pub fn text(event: &Event) -> (String, String) {
    match event {
        Event::NeedsSignIn { ssid, url } => (
            format!("{} wants you to sign in", network(ssid)),
            format!(
                "Nothing was opened, because no throwaway browser is set up for it. The sign-in page is {}",
                escape(url)
            ),
        ),
        Event::Connected { ssid } => (
            format!("Connected to {}", network(ssid)),
            "The sign-in is done.".to_owned(),
        ),
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, zbus::Variant<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

/// Sends the notice. Quiet for a finished sign-in (low urgency), normal for one that is waiting on the owner.
pub async fn send(connection: &zbus::Connection, event: &Event) -> zbus::Result<u32> {
    let (summary, body) = text(event);
    let (icon, urgency) = match event {
        Event::NeedsSignIn { .. } => ("network-wireless-no-route", 1u8),
        Event::Connected { .. } => ("network-wireless", 0u8),
    };
    let mut hints = HashMap::new();
    hints.insert("urgency", zbus::Variant::from(urgency));
    NotificationsProxy::new(connection)
        .await?
        .notify("Autark", 0, icon, &summary, &body, &[], hints, -1)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_cannot_add_markup_to_the_body() {
        let (_, body) = text(&Event::NeedsSignIn {
            ssid: None,
            url: "http://x.example/?a=1&b=<b>hi</b>".into(),
        });
        assert!(body.contains("?a=1&amp;b=&lt;b&gt;hi&lt;/b&gt;"), "{body}");
        assert!(!body.contains("<b>"));
        assert_eq!(escape("&amp;"), "&amp;amp;");
    }

    #[test]
    fn the_notices_name_the_network_and_say_what_happened() {
        let (summary, body) = text(&Event::NeedsSignIn {
            ssid: Some("Hotel".into()),
            url: "http://login.example/".into(),
        });
        assert_eq!(summary, "“Hotel” wants you to sign in");
        assert!(body.contains("no throwaway browser") && body.contains("http://login.example/"));
        assert_eq!(
            text(&Event::Connected { ssid: None }).0,
            "Connected to this network"
        );
    }
}

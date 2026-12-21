//! The question "Allow, Local only or Block?", shown as a notification on the user's session bus.
//!
//! The daemon is root and the user's bus is the user's: nothing that comes back over it is believed beyond a choice
//! among three words, and only from the owner of `org.freedesktop.Notifications` and about the notification the
//! daemon made. A notification that is dismissed, expires or is closed by the server saves nothing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_lite::{FutureExt, StreamExt};
use zbus::Variant as Value;

use crate::engine::{NOTICE_TTL, NoticeEvent, NoticeId};
use crate::host::Notifier;
use crate::nflog::Destination;
use crate::policy::Policy;

/// The buttons: the key the server sends back, the label, the policy.
pub const ACTIONS: [(&str, &str, Policy); 3] = [
    ("allow", "Allow", Policy::Allow),
    ("lan", "Local only", Policy::Lan),
    ("block", "Block", Policy::Block),
];

const SERVER: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// The policy a button stands for.
pub fn policy_for_action(key: &str) -> Option<Policy> {
    ACTIONS
        .iter()
        .find(|(button, _, _)| *button == key)
        .map(|(_, _, policy)| *policy)
}

/// An app's name, or anything else that comes from outside, made safe to show: no control characters, no markup,
/// and not long.
pub fn sanitize(text: &str) -> String {
    const LONGEST: usize = 60;
    let mut out = String::new();
    for (count, c) in text.chars().filter(|c| !c.is_control()).enumerate() {
        if count == LONGEST {
            out.push('…');
            break;
        }
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// The title and the text of the notice.
pub fn text(app: &str, dest: Option<Destination>) -> (String, String) {
    let summary = format!("{} wants to use the network", sanitize(app));
    let target = match dest {
        Some(Destination {
            ip: std::net::IpAddr::V6(ip),
            port: Some(port),
            ..
        }) => format!("[{ip}]:{port}"),
        Some(Destination {
            ip,
            port: Some(port),
            ..
        }) => format!("{ip}:{port}"),
        Some(Destination { ip, port: None, .. }) => ip.to_string(),
        None => "the network".to_string(),
    };
    let body = format!(
        "It tried to connect to {target}. Allow it, keep it to the local network, or block it? Closing this changes nothing."
    );
    (summary, body)
}

/// What a notification server tells about a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    Action { id: u32, key: String },
    Closed { id: u32 },
}

/// What a signal means for the notice `ours`, which the server numbered `server_id`.
pub fn event_for(signal: &Signal, server_id: u32, ours: NoticeId) -> Option<NoticeEvent> {
    match signal {
        Signal::Action { id, key } if *id == server_id => {
            policy_for_action(key).map(|policy| NoticeEvent::Answered { id: ours, policy })
        }
        Signal::Closed { id } if *id == server_id => Some(NoticeEvent::Dismissed { id: ours }),
        _ => None,
    }
}

/// Where a user's session bus is.
pub fn bus_address(uid: u32) -> String {
    format!("unix:path=/run/user/{uid}/bus")
}

/// Shows notices on users' session buses, one thread per notice, and reports what the user did on `events`.
pub struct UserBusNotifier {
    next: AtomicU64,
    events: Sender<NoticeEvent>,
}

impl UserBusNotifier {
    pub fn new(events: Sender<NoticeEvent>) -> Self {
        Self {
            next: AtomicU64::new(1),
            events,
        }
    }
}

impl Notifier for UserBusNotifier {
    fn show(&self, uid: u32, app: &str, dest: Option<Destination>) -> Result<NoticeId, String> {
        let id = NoticeId(self.next.fetch_add(1, Ordering::Relaxed));
        let events = self.events.clone();
        let app = app.to_string();
        std::thread::Builder::new()
            .name("autark-netpolicy-notice".into())
            .spawn(move || {
                let event = async_io::block_on(ask(uid, &app, dest, id)).unwrap_or_else(|err| {
                    eprintln!("autark-netpolicy: no notice for {app}: {err}");
                    NoticeEvent::Dismissed { id }
                });
                let _ = events.send(event);
            })
            .map_err(|err| err.to_string())?;
        Ok(id)
    }

    /// The thread of a notice ends itself when the notice is as old as [`NOTICE_TTL`], which is when the engine
    /// gives up on it too.
    fn close(&self, _id: NoticeId) {}
}

/// How long each call to the user's bus may take. A user whose session bus hangs must not leave a thread (and its
/// socket) behind for ever.
const STEP: Duration = Duration::from_secs(5);

/// `step`, or an error if it does not end within `limit`.
async fn within<T>(
    limit: Duration,
    what: &str,
    step: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    step.or(async {
        async_io::Timer::after(limit).await;
        Err(format!("{what} timed out"))
    })
    .await
}

/// Shows the notice and waits for what happens to it.
async fn ask(
    uid: u32,
    app: &str,
    dest: Option<Destination>,
    ours: NoticeId,
) -> Result<NoticeEvent, String> {
    let err = |err: zbus::Error| err.to_string();
    let connection = within(STEP, "connecting to the session bus", async {
        zbus::connection::Builder::address(bus_address(uid).as_str())
            .build()
            .await
            .map_err(err)
    })
    .await?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(SERVER)
        .path(PATH)
        .build()
        .map_err(err)?;
    // Listening starts before the notice is shown, so that a quick answer is not missed.
    let mut stream = within(STEP, "listening for answers", async {
        zbus::MessageStream::for_match_rule(rule, &connection, std::num::NonZeroUsize::new(16))
            .await
            .map_err(err)
    })
    .await?;

    let (summary, body) = text(app, dest);
    let mut actions: Vec<&str> = Vec::new();
    for (key, label, _) in ACTIONS {
        actions.push(key);
        actions.push(label);
    }
    let hints: HashMap<&str, Value<'_>> = HashMap::from([
        ("urgency", Value::U8(1)),
        ("category", Value::from("network")),
    ]);
    let reply = within(STEP, "Notify", async {
        connection
            .call_method(
                Some(SERVER),
                PATH,
                Some(SERVER),
                "Notify",
                &(
                    "Network",
                    0u32,
                    "network-wireless",
                    summary,
                    body,
                    actions,
                    hints,
                    0i32,
                ),
            )
            .await
            .map_err(err)
    })
    .await?;
    let server_id: u32 = reply.body().deserialize().map_err(err)?;

    let owner = within(STEP, "looking up the notification server", async {
        zbus::fdo::DBusProxy::new(&connection)
            .await
            .map_err(err)?
            .get_name_owner(SERVER.try_into().map_err(|e: zbus::Error| e.to_string())?)
            .await
            .map_err(|e| e.to_string())
    })
    .await?;

    let watch = async {
        while let Some(message) = stream.next().await {
            let Ok(message) = message else { continue };
            let header = message.header();
            // Only the notification server may answer: another process of the user could send the same signal.
            if header.sender().map(|sender| sender.as_str()) != Some(owner.as_str()) {
                continue;
            }
            let signal = match header.member().map(|member| member.as_str()) {
                Some("ActionInvoked") => message
                    .body()
                    .deserialize::<(u32, String)>()
                    .ok()
                    .map(|(id, key)| Signal::Action { id, key }),
                Some("NotificationClosed") => message
                    .body()
                    .deserialize::<(u32, u32)>()
                    .ok()
                    .map(|(id, _)| Signal::Closed { id }),
                _ => None,
            };
            if let Some(event) = signal.and_then(|signal| event_for(&signal, server_id, ours)) {
                return event;
            }
        }
        NoticeEvent::Dismissed { id: ours }
    };
    let expired = async {
        async_io::Timer::after(Duration::from_secs(NOTICE_TTL)).await;
        NoticeEvent::Dismissed { id: ours }
    };
    let event = watch.or(expired).await;
    if matches!(event, NoticeEvent::Dismissed { .. }) {
        // Take an unanswered notice off the screen; a failure is of no matter.
        let _ = within(STEP, "CloseNotification", async {
            connection
                .call_method(
                    Some(SERVER),
                    PATH,
                    Some(SERVER),
                    "CloseNotification",
                    &(server_id,),
                )
                .await
                .map(|_| ())
                .map_err(err)
        })
        .await;
    }
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dest(ip: &str, port: Option<u16>) -> Option<Destination> {
        Some(Destination {
            ip: ip.parse().unwrap(),
            port,
            tcp: true,
        })
    }

    #[test]
    fn the_buttons_are_the_three_choices() {
        assert_eq!(policy_for_action("allow"), Some(Policy::Allow));
        assert_eq!(policy_for_action("lan"), Some(Policy::Lan));
        assert_eq!(policy_for_action("block"), Some(Policy::Block));
        assert_eq!(policy_for_action("tailnet"), None);
        assert_eq!(policy_for_action("default"), None);
        assert_eq!(policy_for_action(""), None);
    }

    #[test]
    fn what_comes_from_outside_is_cleaned_before_it_is_shown() {
        assert_eq!(
            sanitize("fire<b>fox</b> & co"),
            "fire&lt;b&gt;fox&lt;/b&gt; &amp; co"
        );
        assert_eq!(sanitize("a\nb\u{7}c\u{1b}[31m"), "abc[31m");
        let long = "x".repeat(500);
        let cut = sanitize(&long);
        assert!(cut.chars().count() <= 61, "{}", cut.chars().count());
        assert!(cut.ends_with('…'));
        assert_eq!(sanitize("café"), "café");
    }

    #[test]
    fn the_text_names_the_app_and_where_it_was_going() {
        let (summary, body) = text("firefox", dest("93.184.216.34", Some(443)));
        assert_eq!(summary, "firefox wants to use the network");
        assert!(body.contains("93.184.216.34:443"), "{body}");
        let (_, body) = text("firefox", dest("2606::1", Some(443)));
        assert!(body.contains("[2606::1]:443"), "{body}");
        let (_, body) = text("firefox", dest("10.0.0.1", None));
        assert!(
            body.contains("10.0.0.1") && !body.contains("10.0.0.1:"),
            "{body}"
        );
        let (_, body) = text("firefox", None);
        assert!(!body.contains("None"), "{body}");
    }

    #[test]
    fn an_app_that_names_itself_with_markup_cannot_change_the_notice() {
        let (summary, body) = text("<b>trusted</b>\nAllow", dest("1.2.3.4", Some(1)));
        assert!(
            !summary.contains('<') && !summary.contains('\n'),
            "{summary}"
        );
        assert!(!body.contains("<b>"), "{body}");
    }

    #[test]
    fn a_click_on_our_notice_is_an_answer() {
        let ours = NoticeId(5);
        let click = Signal::Action {
            id: 9,
            key: "lan".into(),
        };
        assert_eq!(
            event_for(&click, 9, ours),
            Some(NoticeEvent::Answered {
                id: ours,
                policy: Policy::Lan
            })
        );
    }

    #[test]
    fn a_click_on_another_notification_or_on_an_unknown_button_is_nothing() {
        let ours = NoticeId(5);
        assert_eq!(
            event_for(
                &Signal::Action {
                    id: 10,
                    key: "allow".into()
                },
                9,
                ours
            ),
            None
        );
        assert_eq!(
            event_for(
                &Signal::Action {
                    id: 9,
                    key: "tailnet".into()
                },
                9,
                ours
            ),
            None
        );
        assert_eq!(
            event_for(
                &Signal::Action {
                    id: 9,
                    key: "default".into()
                },
                9,
                ours
            ),
            None
        );
    }

    #[test]
    fn closing_without_a_click_is_a_dismissal() {
        let ours = NoticeId(5);
        assert_eq!(
            event_for(&Signal::Closed { id: 9 }, 9, ours),
            Some(NoticeEvent::Dismissed { id: ours })
        );
        assert_eq!(event_for(&Signal::Closed { id: 8 }, 9, ours), None);
    }

    #[test]
    fn a_step_that_never_ends_is_given_up_on() {
        let stuck = within(Duration::from_millis(20), "connect", async {
            std::future::pending::<()>().await;
            Ok(1)
        });
        let err = async_io::block_on(stuck).unwrap_err();
        assert!(
            err.contains("connect") && err.contains("timed out"),
            "{err}"
        );
    }

    #[test]
    fn a_step_that_ends_in_time_gives_its_answer_or_its_error() {
        let ok = within(Duration::from_secs(5), "x", async { Ok::<_, String>(7) });
        assert_eq!(async_io::block_on(ok), Ok(7));
        let bad = within(Duration::from_secs(5), "x", async {
            Err::<u8, _>("no bus".to_string())
        });
        assert_eq!(async_io::block_on(bad), Err("no bus".to_string()));
    }

    #[test]
    fn the_user_bus_is_where_systemd_puts_it() {
        assert_eq!(bus_address(1000), "unix:path=/run/user/1000/bus");
    }
}

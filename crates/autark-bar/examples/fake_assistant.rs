//! A stand-in for a voice assistant on the Island: `fake_assistant --private-bus speaking` says over `org.autark.Island1` that
//! it is doing that (`waiting`, `listening`, `finding`, `speaking`, `stranger` or `off`) and stays connected, as a real one
//! does. It prints what the card's switch asks to stderr, and then does it. It refuses the live session's bus.

use futures_util::StreamExt;

#[path = "fake/guard.rs"]
mod guard;

const NAME: &str = "org.autark.Island1";
const PATH: &str = "/org/autark/Island";

fn words(state: &str) -> &'static str {
    match state {
        "listening" => "Listening",
        "finding" => "One moment",
        "speaking" => "It is six in the evening",
        "stranger" => "Was that you?",
        _ => "",
    }
}

async fn say(connection: &zbus::Connection, state: &str) -> zbus::Result<()> {
    let args = ("Ada", state, words(state), "It is six in the evening.");
    connection
        .call_method(Some(NAME), PATH, Some(NAME), "Assistant", &args)
        .await
        .map(|_| ())
}

fn main() {
    let args = guard::private_bus_only("fake_assistant", "to be the person's assistant");
    let state = (args.iter().find(|arg| !arg.starts_with("--"))).map_or("waiting", String::as_str);
    let ran = gtk::glib::MainContext::default().block_on(async move {
        let connection = zbus::Connection::session().await?;
        // The Island may start after this.
        let mut tries = 0;
        while let Err(error) = say(&connection, state).await {
            tries += 1;
            if tries > 100 {
                return Err(error);
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
        }
        let island = zbus::Proxy::new(&connection, NAME, PATH, NAME).await?;
        let mut switched = island.receive_signal("AssistantListen").await?;
        while let Some(signal) = switched.next().await {
            let on: bool = signal.body().deserialize()?;
            eprintln!("fake_assistant: listen({on})");
            say(&connection, if on { "waiting" } else { "off" }).await?;
        }
        zbus::Result::Ok(())
    });
    if let Err(error) = ran {
        eprintln!("fake_assistant: {error}");
        std::process::exit(1);
    }
}

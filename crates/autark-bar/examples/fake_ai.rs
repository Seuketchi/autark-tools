//! A stand-in for `autark-ai` for measuring Kith's face in the bar: it owns `org.autark.AI1` on the session bus with the
//! `State` word given first (`fake_ai --private-bus thinking`; `idle` by default) and no suggestions. Same rule as
//! `fake_agents`: private bus only.

#[path = "fake/guard.rs"]
mod guard;

struct Ai {
    state: String,
}

#[zbus::interface(name = "org.autark.AI1")]
impl Ai {
    fn open_suggestions(&self) -> String {
        "[]".into()
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn state(&self) -> String {
        self.state.clone()
    }
}

fn main() {
    let args = guard::private_bus_only("fake_ai", "org.autark.AI1");
    let state = args
        .into_iter()
        .find(|a| !a.starts_with("--"))
        .unwrap_or_else(|| "idle".into());
    let served = gtk::glib::MainContext::default().block_on(async move {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.AI1")
            .serve_at("/org/autark/AI1", Ai { state })
            .build()
            .await?;
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_ai: {error}");
        std::process::exit(1);
    }
}

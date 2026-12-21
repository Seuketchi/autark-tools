//! A stand-in for `autark-agentd` for measuring the island without a real agent: it owns `org.autark.Agents1` on the
//! session bus and says two sessions are working (`fake_agents --private-bus`), or none (`fake_agents --private-bus idle`), or
//! that nothing ever ran (`empty`). It also gives the properties the agents page reads (usage by day and hour, limit windows
//! of a Codex plan, projects) as made-up numbers.
//! It touches nothing else. It runs only on a private bus (`dbus-run-session`) and refuses the live session's, where the
//! real bar would show an agent that is not there.

struct Agents {
    working: u32,
    /// Nothing has ever run: the new properties are empty (`fake_agents --private-bus empty`).
    empty: bool,
    /// Only Codex has ever run, the one agent with a limit window: one provider on the page (`fake_agents --private-bus solo`).
    solo: bool,
}

type Row = (
    String,
    String,
    String,
    String,
    u32,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
);

type Usage = (u32, String, String, String, u64, u64, u64, u64, u64);
type Hours = (u32, String, String, u64, u64, u64, u64, u64);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A few weeks of made-up use, in UTC days: some days quiet, weekends lighter, three agents and four projects.
fn usage(now: u64) -> Vec<Usage> {
    let today = (now / 86_400_000) as u32;
    let mut rows = Vec::new();
    for back in 0..84u32 {
        let day = today - back;
        let weekend = (day + 3) % 7 >= 5;
        if back % 11 == 6 || (weekend && back % 3 == 0) {
            continue;
        }
        let load = u64::from(1 + (back * 7 + 3) % 5) * if weekend { 1 } else { 3 };
        for (agent, model, project, share) in [
            ("claude", "claude-sonnet-5-5", "autark", 4),
            ("claude", "claude-opus-5-5", "acme", 1),
            ("codex", "gpt-5-codex", "autark", 2),
            ("opencode", "claude-haiku-4-5", "notes", 1),
        ] {
            if agent == "opencode" && back % 4 != 0 {
                continue;
            }
            let unit = load * share * 40_000;
            rows.push((
                day,
                agent.to_owned(),
                model.to_owned(),
                project.to_owned(),
                load * share * 3,
                unit,
                unit / 4,
                unit * 20,
                unit / 3,
            ));
        }
    }
    rows
}

/// The last 36 hours, with a gap at night.
fn hours(now: u64) -> Vec<Hours> {
    let hour_now = (now / 3_600_000) as u32;
    let mut rows = Vec::new();
    for back in 0..36u32 {
        let hour = hour_now - back;
        if hour % 5 == 4 {
            continue;
        }
        let load = u64::from(1 + (hour * 5) % 4);
        rows.push((
            hour,
            "claude".to_owned(),
            "claude-sonnet-5-5".to_owned(),
            load * 4,
            load * 12_000,
            load * 3_000,
            load * 250_000,
            load * 4_000,
        ));
        if hour.is_multiple_of(3) {
            rows.push((
                hour,
                "codex".to_owned(),
                "gpt-5-codex".to_owned(),
                load,
                load * 9_000,
                load * 2_000,
                load * 90_000,
                0,
            ));
        }
    }
    rows
}

#[zbus::interface(name = "org.autark.Agents1")]
impl Agents {
    #[zbus(property)]
    fn working(&self) -> u32 {
        self.working * 2
    }

    #[zbus(property)]
    fn sessions(&self) -> Vec<Row> {
        if self.empty {
            return Vec::new();
        }
        let now = now_ms();
        let working = if self.working > 0 { "working" } else { "idle" };
        vec![
            (
                "claude".into(),
                "fake".into(),
                working.into(),
                "claude-opus-5-5".into(),
                3,
                1_200_000,
                18_400,
                9_000_000,
                220_000,
                now - 5 * 60_000 - 12_000,
                now - 2_000,
            ),
            (
                "codex".into(),
                "fake-codex".into(),
                working.into(),
                "gpt-5-codex".into(),
                2,
                300_000,
                4_100,
                1_000_000,
                0,
                now - 48_000,
                now - 1_000,
            ),
            (
                "copilot".into(),
                "fake-copilot".into(),
                "idle".into(),
                "gpt-5".into(),
                1,
                0,
                900,
                0,
                0,
                now - 3 * 3_600_000,
                now - 2 * 3_600_000,
            ),
        ]
        .into_iter()
        .filter(|row| !self.solo || row.0 == "codex")
        .filter(|row| self.working > 0 || row.2 == "idle")
        .collect()
    }

    #[zbus(property)]
    fn limits(&self) -> Vec<(String, String, u64, u64)> {
        Vec::new()
    }

    #[zbus(property)]
    fn projects(&self) -> Vec<(String, String, String)> {
        if self.empty {
            return Vec::new();
        }
        vec![
            ("claude".into(), "fake".into(), "autark".into()),
            ("codex".into(), "fake-codex".into(), "acme".into()),
            ("copilot".into(), "fake-copilot".into(), "notes".into()),
        ]
    }

    #[zbus(property)]
    fn windows(&self) -> Vec<(String, String, u32, u32, u64, u64)> {
        if self.empty {
            return Vec::new();
        }
        let now = now_ms();
        vec![
            (
                "codex".into(),
                "plus".into(),
                300,
                345,
                now / 1000 + 2 * 3600 + 600,
                now - 60_000,
            ),
            (
                "codex".into(),
                "plus".into(),
                10_080,
                820,
                now / 1000 + 3 * 86_400 + 4 * 3600,
                now - 30 * 60_000,
            ),
        ]
    }

    #[zbus(property)]
    fn usage(&self) -> Vec<Usage> {
        if self.empty {
            Vec::new()
        } else {
            let mut rows = usage(now_ms());
            rows.retain(|r| !self.solo || r.1 == "codex");
            rows
        }
    }

    #[zbus(property)]
    fn hours(&self) -> Vec<Hours> {
        if self.empty {
            Vec::new()
        } else {
            let mut rows = hours(now_ms());
            rows.retain(|r| !self.solo || r.1 == "codex");
            rows
        }
    }

    #[zbus(property)]
    fn zone_offset(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn scanning(&self) -> bool {
        false
    }
}

#[path = "fake/guard.rs"]
mod guard;

fn main() {
    let args = guard::private_bus_only("fake_agents", "org.autark.Agents1");
    let working = u32::from(!args.iter().any(|a| a == "idle" || a == "empty"));
    let empty = args.iter().any(|a| a == "empty");
    let solo = args.iter().any(|a| a == "solo");
    let served = gtk::glib::MainContext::default().block_on(async move {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Agents1")
            .serve_at(
                "/org/autark/Agents1",
                Agents {
                    working,
                    empty,
                    solo,
                },
            )
            .build()
            .await?;
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_agents: {error}");
        std::process::exit(1);
    }
}

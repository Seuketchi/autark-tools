//! The agents page: what `autark-agentd` (`org.autark.Agents1`) says about coding agents at work. The model is plain data
//! so the words are tested; the watcher at the bottom reads the bus. Only counts, names and times come across the bus,
//! never anything from the logs.

use std::time::Duration;

use super::state::Notice;

pub const SERVICE: &str = "org.autark.Agents1";
pub const PAGE: &str = "agents";
/// How long to wait before reading again when the service did not answer just after it appeared.
const RETRY: Duration = Duration::from_millis(300);

/// One session as `Sessions` gives it: agent, id, state, model, turns, input, output, cache read, cache write, when the
/// turn started, when it was last seen.
pub type Row = (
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub available: bool,
    pub working: u32,
    pub rows: Vec<Row>,
}

fn title(agent: &str) -> &str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "copilot" => "Copilot",
        other => other,
    }
}

/// `950`, `1.2k`, `34k`, `2.1M`.
pub fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1000.0),
        10_000..=999_999 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// `45 s`, `2 min 5 s`, `1 h 3 min`.
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

impl Model {
    /// What the strip says while no notice is showing: nothing when no agent is working.
    pub fn glance(&self) -> Option<String> {
        if !self.available || self.working == 0 {
            return None;
        }
        let working: Vec<&Row> = self.rows.iter().filter(|r| r.2 == "working").collect();
        Some(match (self.working, working.as_slice()) {
            (1, [row]) => format!("{} is working", title(&row.0)),
            (n, _) => format!("{n} agents working"),
        })
    }
}

/// The pulse when a turn ends: one line in the strip.
pub fn finished(agent: &str, model: &str, duration_ms: u64, output_tokens: u64) -> Notice {
    let mut text = format!("{} finished", title(agent));
    if !model.is_empty() {
        text.push_str(&format!(" · {model}"));
    }
    text.push_str(&format!(
        " · {} out · {}",
        tokens(output_tokens),
        duration(duration_ms)
    ));
    // One key for all agents: a second finish replaces the first on screen instead of piling up.
    Notice::new("agent-finished", &text, Duration::from_secs(6))
}

/// What the watcher tells the island.
#[derive(Debug)]
pub enum Event {
    /// The service came (`true`) or went (`false`).
    Service(bool),
    State {
        working: u32,
        rows: Vec<Row>,
    },
    Finished {
        agent: String,
        model: String,
        duration_ms: u64,
        output_tokens: u64,
    },
}

#[zbus::proxy(
    interface = "org.autark.Agents1",
    default_service = "org.autark.Agents1",
    default_path = "/org/autark/Agents1"
)]
trait Agents {
    #[zbus(property)]
    fn working(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn sessions(&self) -> zbus::Result<Vec<Row>>;

    // What the agents page reads while it is open (see [`follow`]).
    #[zbus(property)]
    fn limits(&self) -> zbus::Result<Vec<super::usage::LimitRow>>;

    #[zbus(property)]
    fn projects(&self) -> zbus::Result<Vec<super::usage::ProjectRow>>;

    #[zbus(property)]
    fn windows(&self) -> zbus::Result<Vec<super::usage::WindowRow>>;

    #[zbus(property)]
    fn usage(&self) -> zbus::Result<Vec<super::usage::UsageRow>>;

    #[zbus(property)]
    fn hours(&self) -> zbus::Result<Vec<super::usage::HourRow>>;

    #[zbus(property)]
    fn zone_offset(&self) -> zbus::Result<i32>;

    #[zbus(property)]
    fn scanning(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn turn_finished(
        &self,
        agent: &str,
        session: &str,
        model: &str,
        duration_ms: u64,
        output_tokens: u64,
    ) -> zbus::Result<()>;
}

/// The service's two proxies: one that keeps its properties cached, only for hearing that something changed (an uncached
/// proxy's `receive_*_changed` streams end at once, so nothing would refresh until the service started or stopped), and
/// one that does not, for reading (the cache of the first does not follow a service that went and came back: it goes on
/// giving what the old one said).
async fn proxies(
    connection: &zbus::Connection,
) -> zbus::Result<(AgentsProxy<'static>, AgentsProxy<'static>)> {
    let changes = AgentsProxy::new(connection).await?;
    let reads = AgentsProxy::builder(connection)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    Ok((changes, reads))
}

/// How long to wait after a change before reading, so that the several properties that change together are read once.
const SETTLE: Duration = Duration::from_millis(200);

/// What the agents page reads from the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prop {
    Sessions,
    Limits,
    Projects,
    Windows,
    Usage,
    Hours,
    /// Never changes while the service runs: read when the service (re)appears.
    Zone,
    Scanning,
}

/// The properties that changed and are waiting to be read: each once, however often it changed.
#[derive(Debug, Default)]
pub struct Pending(std::collections::BTreeSet<Prop>);

impl Pending {
    /// Everything: for the first reading and for a service that has just appeared.
    pub fn all() -> Pending {
        Pending(
            [
                Prop::Sessions,
                Prop::Limits,
                Prop::Projects,
                Prop::Windows,
                Prop::Usage,
                Prop::Hours,
                Prop::Zone,
                Prop::Scanning,
            ]
            .into(),
        )
    }

    pub fn note(&mut self, prop: Prop) {
        self.0.insert(prop);
    }

    /// What is waiting, now no longer.
    pub fn take(&mut self) -> Vec<Prop> {
        std::mem::take(&mut self.0).into_iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Reads one property into `data`; what could not be read is left as it was.
async fn read_prop(
    proxy: &AgentsProxy<'_>,
    data: &mut super::usage::Data,
    prop: Prop,
) -> zbus::Result<()> {
    match prop {
        Prop::Sessions => data.sessions = proxy.sessions().await?,
        Prop::Limits => data.limits = proxy.limits().await?,
        Prop::Projects => data.projects = proxy.projects().await?,
        Prop::Windows => data.windows = proxy.windows().await?,
        Prop::Usage => data.usage = proxy.usage().await?,
        Prop::Hours => data.hours = proxy.hours().await?,
        Prop::Zone => data.zone = proxy.zone_offset().await?,
        Prop::Scanning => data.scanning = proxy.scanning().await?,
    }
    Ok(())
}

/// Reads everything the agents page shows and hands it to `on`, then again whenever the service says something changed
/// (only the property that changed is read), until the future is dropped. It is started when the page opens and dropped
/// when it closes, so with the page closed nothing here runs. A service that is not there yet is waited for: the page
/// shows nothing until it appears, then reads it all.
pub async fn follow(on: impl FnMut(super::usage::Data)) -> zbus::Result<()> {
    follow_on(&zbus::Connection::session().await?, on).await
}

/// [`follow`] on a connection of the caller's.
async fn follow_on(
    connection: &zbus::Connection,
    mut on: impl FnMut(super::usage::Data),
) -> zbus::Result<()> {
    use futures_util::{FutureExt, StreamExt};
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?
        .fuse();
    let (proxy, reads) = proxies(connection).await?;
    let mut changes = futures_util::stream::select_all(vec![
        proxy
            .receive_sessions_changed()
            .await
            .map(|_| Prop::Sessions)
            .boxed_local(),
        proxy
            .receive_limits_changed()
            .await
            .map(|_| Prop::Limits)
            .boxed_local(),
        proxy
            .receive_projects_changed()
            .await
            .map(|_| Prop::Projects)
            .boxed_local(),
        proxy
            .receive_windows_changed()
            .await
            .map(|_| Prop::Windows)
            .boxed_local(),
        proxy
            .receive_usage_changed()
            .await
            .map(|_| Prop::Usage)
            .boxed_local(),
        proxy
            .receive_hours_changed()
            .await
            .map(|_| Prop::Hours)
            .boxed_local(),
        proxy
            .receive_scanning_changed()
            .await
            .map(|_| Prop::Scanning)
            .boxed_local(),
    ]);
    let mut present = bus.name_has_owner(SERVICE.try_into()?).await?;
    let mut pending = Pending::all();
    let mut data = super::usage::Data::default();
    let mut failures = 0;
    loop {
        if present {
            for prop in pending.take() {
                if read_prop(&reads, &mut data, prop).await.is_err() {
                    // Just after the service took its name it may not answer yet: that property is read again shortly.
                    pending.note(prop);
                }
            }
            if pending.is_empty() {
                failures = 0;
            } else {
                failures += 1;
            }
        } else {
            data = super::usage::Data::default();
            pending = Pending::all();
        }
        on(data.clone());
        if !pending.is_empty() && present {
            if failures > 5 {
                // Not answering: wait for it to change before trying again.
                failures = 0;
                pending.take();
            } else {
                gtk::glib::timeout_future(RETRY).await;
                continue;
            }
        }
        // Wait for the service to come or go, or for a property to change.
        futures_util::select_biased! {
            change = owners.next() => {
                let Some(change) = change else { return Ok(()) };
                present = change.args()?.new_owner.is_some();
                pending = Pending::all();
            }
            prop = changes.next() => {
                let Some(prop) = prop else { return Ok(()) };
                pending.note(prop);
            }
        }
        gtk::glib::timeout_future(SETTLE).await;
        while let Some(Some(prop)) = changes.next().now_or_never() {
            pending.note(prop);
        }
        while let Some(Some(change)) = owners.next().now_or_never() {
            present = change.args()?.new_owner.is_some();
            pending = Pending::all();
        }
    }
}

/// Watches the service until the channel closes: its coming and going, its two properties, and the end of each turn.
pub async fn watch(events: async_channel::Sender<Event>) -> zbus::Result<()> {
    watch_on(&zbus::Connection::session().await?, events).await
}

/// [`watch`] on a connection of the caller's.
async fn watch_on(
    connection: &zbus::Connection,
    events: async_channel::Sender<Event>,
) -> zbus::Result<()> {
    use futures_util::StreamExt;
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?
        .fuse();
    let (proxy, reads) = proxies(connection).await?;
    let mut working = proxy.receive_working_changed().await.fuse();
    let mut sessions = proxy.receive_sessions_changed().await.fuse();
    let mut finishes = proxy.receive_turn_finished().await?.fuse();

    async fn read_once(proxy: &AgentsProxy<'_>) -> Option<Event> {
        let working = proxy.working().await.ok()?;
        let rows = proxy.sessions().await.ok()?;
        Some(Event::State { working, rows })
    }

    /// Reads the state; if that fails (the service has just taken its name and is not answering yet), once more shortly
    /// after.
    async fn read(proxy: &AgentsProxy<'_>) -> Option<Event> {
        if let Some(state) = read_once(proxy).await {
            return Some(state);
        }
        gtk::glib::timeout_future(RETRY).await;
        read_once(proxy).await
    }

    let present = bus.name_has_owner(SERVICE.try_into()?).await?;
    let _ = events.send(Event::Service(present)).await;
    if present && let Some(state) = read(&reads).await {
        let _ = events.send(state).await;
    }
    loop {
        let event = futures_util::select_biased! {
            change = owners.next() => {
                let Some(change) = change else { break };
                let args = change.args()?;
                if args.name.as_str() != SERVICE { continue }
                let up = args.new_owner.is_some();
                let _ = events.send(Event::Service(up)).await;
                if up { read(&reads).await } else { Some(Event::State { working: 0, rows: Vec::new() }) }
            }
            _ = working.next() => read(&reads).await,
            _ = sessions.next() => read(&reads).await,
            signal = finishes.next() => {
                let Some(signal) = signal else { break };
                let Ok(args) = signal.args() else { continue };
                Some(Event::Finished {
                    agent: args.agent.to_owned(),
                    model: args.model.to_owned(),
                    duration_ms: args.duration_ms,
                    output_tokens: args.output_tokens,
                })
            }
        };
        if let Some(event) = event
            && events.send(event).await.is_err()
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(agent: &str, state: &str, model: &str, out: u64) -> Row {
        (
            agent.into(),
            "s".into(),
            state.into(),
            model.into(),
            3,
            1,
            out,
            0,
            0,
            0,
            0,
        )
    }

    fn model(rows: Vec<Row>) -> Model {
        Model {
            available: true,
            working: rows.iter().filter(|r| r.2 == "working").count() as u32,
            rows,
        }
    }

    #[test]
    fn the_strip_names_the_agent_when_one_works_and_counts_when_several_do() {
        assert_eq!(
            model(vec![
                row("claude", "working", "m", 5),
                row("codex", "idle", "m", 5)
            ])
            .glance()
            .as_deref(),
            Some("Claude is working")
        );
        assert_eq!(
            model(vec![
                row("claude", "working", "", 5),
                row("codex", "working", "", 5),
                row("copilot", "idle", "", 5)
            ])
            .glance()
            .as_deref(),
            Some("2 agents working")
        );
        assert_eq!(model(vec![row("claude", "idle", "m", 5)]).glance(), None);
        assert_eq!(Model::default().glance(), None);
        assert_eq!(
            Model {
                available: false,
                working: 2,
                rows: Vec::new()
            }
            .glance(),
            None
        );
    }

    #[test]
    fn a_property_that_changed_often_is_read_once_and_only_that_one() {
        let mut pending = Pending::default();
        assert!(pending.is_empty());
        pending.note(Prop::Hours);
        pending.note(Prop::Hours);
        pending.note(Prop::Sessions);
        pending.note(Prop::Hours);
        assert_eq!(pending.take(), [Prop::Sessions, Prop::Hours]);
        assert!(pending.is_empty() && pending.take().is_empty());
        // A service that has just appeared is read whole.
        assert_eq!(Pending::all().take().len(), 8);
    }

    // The service, faked: the same interface on a bus of the test's own, so that what the Island does when a property
    // changes is the real code reading a real bus.
    mod bus {
        use super::super::*;
        use crate::island::usage::{HourRow, LimitRow, ProjectRow, UsageRow, WindowRow};
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Command, Stdio};

        const PATH: &str = "/org/autark/Agents1";

        /// A bus of the test's own, in a folder of its own: the process is killed and the folder removed when the test ends,
        /// however it ends.
        pub struct Daemon(Child, pub String, std::path::PathBuf);

        impl Drop for Daemon {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }

        impl Daemon {
            /// `None`, with a note, when there is no `dbus-daemon` to start.
            pub fn new() -> Option<Daemon> {
                use std::sync::atomic::{AtomicU32, Ordering};
                static COUNT: AtomicU32 = AtomicU32::new(0);
                let dir = std::env::temp_dir().join(format!(
                    "autark-agents-{}-{}",
                    std::process::id(),
                    COUNT.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir_all(&dir).unwrap();
                let config = dir.join("bus.conf");
                std::fs::write(
                    &config,
                    format!(
                        "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
                         <policy context=\"default\"><allow send_type=\"method_call\"/><allow send_type=\"method_return\"/><allow send_type=\"error\"/><allow send_type=\"signal\"/><allow receive_type=\"method_call\"/><allow receive_type=\"method_return\"/><allow receive_type=\"error\"/><allow receive_type=\"signal\"/><allow own=\"*\"/></policy>\
                         </busconfig>",
                        dir.display()
                    ),
                )
                .unwrap();
                let spawned = Command::new("dbus-daemon")
                    .arg(format!("--config-file={}", config.display()))
                    .args(["--nofork", "--print-address=1"])
                    .stdout(Stdio::piped())
                    .spawn();
                let mut child = match spawned {
                    Ok(child) => child,
                    Err(err) => {
                        eprintln!("skipped: no dbus-daemon to start ({err})");
                        let _ = std::fs::remove_dir_all(&dir);
                        return None;
                    }
                };
                let mut address = String::new();
                BufReader::new(child.stdout.take().unwrap())
                    .read_line(&mut address)
                    .unwrap();
                Some(Daemon(child, address.trim().to_owned(), dir))
            }

            pub fn connect(&self) -> zbus::Connection {
                zbus::block_on(zbus::connection::Builder::address(self.1.as_str()).build()).unwrap()
            }
        }

        pub struct Fake {
            pub working: u32,
            pub sessions: Vec<Row>,
        }

        #[zbus::interface(name = "org.autark.Agents1")]
        impl Fake {
            #[zbus(property)]
            fn working(&self) -> u32 {
                self.working
            }
            #[zbus(property)]
            fn sessions(&self) -> Vec<Row> {
                self.sessions.clone()
            }
            #[zbus(property)]
            fn limits(&self) -> Vec<LimitRow> {
                Vec::new()
            }
            #[zbus(property)]
            fn projects(&self) -> Vec<ProjectRow> {
                Vec::new()
            }
            #[zbus(property)]
            fn windows(&self) -> Vec<WindowRow> {
                Vec::new()
            }
            #[zbus(property)]
            fn usage(&self) -> Vec<UsageRow> {
                Vec::new()
            }
            #[zbus(property)]
            fn hours(&self) -> Vec<HourRow> {
                Vec::new()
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

        /// The service takes its name on `connection`, saying what it says now.
        pub async fn serve(connection: &zbus::Connection, working: u32, sessions: Vec<Row>) {
            connection
                .object_server()
                .at(PATH, Fake { working, sessions })
                .await
                .unwrap();
            connection.request_name(SERVICE).await.unwrap();
        }

        /// What the service now says, as it would after an agent started or ended a turn: the properties change and the
        /// service says so.
        pub async fn set(connection: &zbus::Connection, working: u32, sessions: Vec<Row>) {
            let iface = connection
                .object_server()
                .interface::<_, Fake>(PATH)
                .await
                .unwrap();
            {
                let mut fake = iface.get_mut().await;
                fake.working = working;
                fake.sessions = sessions;
            }
            let fake = iface.get().await;
            fake.working_changed(iface.signal_emitter()).await.unwrap();
            fake.sessions_changed(iface.signal_emitter()).await.unwrap();
        }
    }

    /// Runs `scenario` next to `watcher` (which must not end first) on a main loop of the test's own, within five seconds.
    fn run<T>(
        watcher: impl std::future::Future<Output = zbus::Result<()>>,
        scenario: impl std::future::Future<Output = T>,
    ) -> T {
        use futures_util::future::{Either, select};
        let context = gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let scenario = Box::pin(async {
                        let limit = Box::pin(gtk::glib::timeout_future(Duration::from_secs(5)));
                        match select(Box::pin(scenario), limit).await {
                            Either::Left((done, _)) => done,
                            Either::Right(_) => panic!("timed out"),
                        }
                    });
                    match select(Box::pin(watcher), scenario).await {
                        Either::Left((ended, _)) => panic!("the watcher ended: {ended:?}"),
                        Either::Right((done, _)) => done,
                    }
                })
            })
            .unwrap()
    }

    /// Long enough for the first readings, and their retries, to be over: what changes after this is heard as a change.
    async fn settled() {
        gtk::glib::timeout_future(RETRY * 2 + SETTLE * 2).await;
    }

    /// Waits until `seen` says yes, looking every 20 ms.
    async fn until(mut seen: impl FnMut() -> bool) {
        while !seen() {
            gtk::glib::timeout_future(Duration::from_millis(20)).await;
        }
    }

    #[test]
    fn a_property_that_changes_reaches_the_page_without_a_restart() {
        use std::{cell::RefCell, rc::Rc};
        let Some(daemon) = bus::Daemon::new() else {
            return;
        };
        let service = daemon.connect();
        let reader = daemon.connect();
        let data = Rc::new(RefCell::new(crate::island::usage::Data::default()));
        let sink = data.clone();
        let watcher = follow_on(&reader, move |now| *sink.borrow_mut() = now);
        run(watcher, async {
            zbus::block_on(bus::serve(&service, 0, vec![row("claude", "idle", "m", 1)]));
            // The page reads the service once it is there; only then does it wait for changes.
            until(|| data.borrow().sessions.len() == 1).await;
            assert_eq!(data.borrow().sessions[0].2, "idle");
            settled().await;
            // The next change is heard, without the service stopping and starting.
            zbus::block_on(bus::set(
                &service,
                1,
                vec![row("claude", "working", "m", 5)],
            ));
            until(|| {
                data.borrow()
                    .sessions
                    .first()
                    .is_some_and(|s| s.2 == "working")
            })
            .await;
            zbus::block_on(bus::set(&service, 0, vec![row("claude", "idle", "m", 9)]));
            until(|| {
                data.borrow()
                    .sessions
                    .first()
                    .is_some_and(|s| s.2 == "idle" && s.6 == 9)
            })
            .await;
        });
    }

    #[test]
    fn a_service_that_goes_and_comes_back_with_other_values_is_read_again_and_still_heard() {
        use std::{cell::RefCell, rc::Rc};
        let Some(daemon) = bus::Daemon::new() else {
            return;
        };
        let service = daemon.connect();
        let reader = daemon.connect();
        let data = Rc::new(RefCell::new(crate::island::usage::Data::default()));
        let sink = data.clone();
        let watcher = follow_on(&reader, move |now| *sink.borrow_mut() = now);
        let state = |data: &Rc<RefCell<crate::island::usage::Data>>| {
            data.borrow()
                .sessions
                .first()
                .map(|s| (s.0.clone(), s.2.clone()))
        };
        run(watcher, async {
            zbus::block_on(bus::serve(
                &service,
                1,
                vec![row("claude", "working", "m", 5)],
            ));
            until(|| state(&data) == Some(("claude".into(), "working".into()))).await;
            settled().await;
            // The service goes: the page shows nothing. It comes back saying something else: that is what shows.
            zbus::block_on(service.close()).unwrap();
            until(|| data.borrow().sessions.is_empty()).await;
            let back = daemon.connect();
            zbus::block_on(bus::serve(&back, 1, vec![row("codex", "idle", "m", 7)]));
            until(|| state(&data) == Some(("codex".into(), "idle".into()))).await;
            settled().await;
            // And what it says after that is heard too.
            zbus::block_on(bus::set(&back, 1, vec![row("codex", "working", "m", 8)]));
            until(|| state(&data) == Some(("codex".into(), "working".into()))).await;
        });
    }

    #[test]
    fn the_strip_hears_an_agent_start_and_stop_without_a_restart() {
        let Some(daemon) = bus::Daemon::new() else {
            return;
        };
        let service = daemon.connect();
        let reader = daemon.connect();
        let (sender, events) = async_channel::unbounded();
        let watcher = watch_on(&reader, sender);
        run(watcher, async {
            zbus::block_on(bus::serve(
                &service,
                1,
                vec![row("claude", "working", "m", 5)],
            ));
            // Told what the service says when it appears; only then does it wait for changes.
            let state = |want: u32| {
                let events = events.clone();
                async move {
                    while !matches!(events.recv().await.unwrap(), Event::State { working, .. } if working == want)
                    {
                    }
                }
            };
            state(1).await;
            settled().await;
            while events.try_recv().is_ok() {}
            zbus::block_on(bus::set(
                &service,
                2,
                vec![row("claude", "working", "m", 5)],
            ));
            state(2).await;
            settled().await;
            while events.try_recv().is_ok() {}
            zbus::block_on(bus::set(&service, 0, Vec::new()));
            state(0).await;
        });
    }

    #[test]
    fn the_pulse_is_one_line_and_replaces_the_last() {
        let n = finished("claude", "claude-sonnet-5-5", 125_000, 1234);
        assert_eq!(
            n.text,
            "Claude finished · claude-sonnet-5-5 · 1.2k out · 2 min 5 s"
        );
        assert_eq!(n.key, finished("codex", "", 3000, 0).key);
        assert_eq!(
            finished("codex", "", 3000, 0).text,
            "Codex finished · 0 out · 3 s"
        );
        assert_eq!(
            finished("newagent", "", 1000, 1).text,
            "newagent finished · 1 out · 1 s"
        );
    }
}

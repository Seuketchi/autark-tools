//! `autark-agentd`: watches the logs of coding agents (read-only) and serves `org.autark.Agents1` on the session bus.
//!
//! ```text
//! autark-agentd           run until stopped
//! autark-agentd --once    print each session's state, counts and model once (no log text) and exit
//! autark-agentd statusline   for Claude Code's `statusLine` setting: reads its JSON on stdin, keeps Claude's plan
//!                            limits (numbers only) for the daemon and prints one short line (opt-in; see the docs)
//! ```
//!
//! It never writes into an agent's folder, and puts no line of a log on the bus or in the journal: only counts, model
//! names, timestamps and states.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autark_agentd::bus::{self, Agents, Extra, Snapshot};
use autark_agentd::engine::Engine;
use autark_agentd::history::Zone;
use autark_agentd::time::now_ms;
use autark_agentd::tracker::Change;
use autark_agentd::{Agent, notice, scan, statusline, watch::Watcher};

/// Waits for more changes after the first, so a burst of writes is read once.
const SETTLE: Duration = Duration::from_millis(250);
/// While the history is still being read or a pass is due to land, the properties are looked at this often.
const QUICK: Duration = Duration::from_secs(2);
/// Without a write, the clock still moves: a turn that went quiet is shown idle and old sessions are dropped.
const TICK: Duration = Duration::from_secs(60);

fn main() {
    let once = std::env::args().skip(1).any(|a| a == "--once");
    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("usage: autark-agentd [--once | statusline]");
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("statusline") {
        // Whatever happens, Claude Code's status line must not show an error: this command always succeeds.
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let line = statusline::run(&scan::state_dir(&home), std::io::stdin(), now_ms());
            println!("{line}");
        }
        return;
    }
    let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
    else {
        eprintln!("autark-agentd: no HOME");
        std::process::exit(1);
    };
    let result = if once {
        report(&home)
    } else {
        async_io::block_on(run(&home))
    };
    if let Err(err) = result {
        eprintln!("autark-agentd: {err}");
        std::process::exit(1);
    }
}

fn report(home: &std::path::Path) -> Result<(), String> {
    let mut engine = Engine::new(home);
    let now = now_ms();
    engine.replay(now);
    for s in engine.tracker.sessions(now) {
        println!(
            "{}\t{}\t{}\t{}\tturns {}\tin {} out {} cache {}+{}",
            s.agent.name(),
            s.id,
            s.state.name(),
            if s.model.is_empty() { "-" } else { &s.model },
            s.turns,
            s.tokens.input,
            s.tokens.output,
            s.tokens.cache_read,
            s.tokens.cache_write
        );
    }
    Ok(())
}

async fn run(home: &std::path::Path) -> Result<(), String> {
    let mut engine = Engine::new(home);
    engine.replay(now_ms());
    let limits_file = statusline::file(&scan::state_dir(home));
    // What a status line command cut short left behind.
    if let Some(dir) = limits_file.parent() {
        scan::sweep_stale(dir, std::time::SystemTime::now());
    }
    let settings: notice::Settings = autark_common::config::load("agentd");
    let mut burst = notice::Burst::default();
    let mut limits_seen = None;
    if let Some(reading) = statusline::poll(&limits_file, &mut limits_seen) {
        engine
            .tracker
            .note_windows(Agent::Claude, reading.at, None, &reading.windows());
    }
    let snapshot = Arc::new(Mutex::new(Snapshot::of(
        &engine.tracker.sessions(now_ms()),
        &engine.tracker.limits(),
    )));
    let extra = Arc::new(Mutex::new(Extra::of(
        &engine.tracker.sessions(now_ms()),
        &engine.tracker.windows(),
    )));
    let (wake, usage) = autark_agentd::scan::spawn(home, Zone::local());
    let mut shown_usage = 0u64;
    let mut shown_days = 0u64;
    let mut shown_hours = 0u64;
    let mut shown_scanning = true;
    // Set when a Claude log was written: the status line command runs a moment after, so look at its file again soon.
    let mut recheck = false;
    let connection = zbus::connection::Builder::session()
        .name(bus::NAME)
        .serve_at(
            bus::PATH,
            Agents {
                snapshot: snapshot.clone(),
                extra: extra.clone(),
                usage: usage.clone(),
            },
        )
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let iface = connection
        .object_server()
        .interface::<_, Agents>(bus::PATH)
        .await
        .map_err(|e| e.to_string())?;

    let mut watcher = Watcher::new(home).map_err(|e| format!("inotify: {e}"))?;
    watcher.rescan();
    if watcher.refused > 0 {
        eprintln!(
            "autark-agentd: {} folders could not be watched (fs.inotify.max_user_watches?)",
            watcher.refused
        );
    }
    let ready = async_io::Async::new(watcher.fd().try_clone().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;

    loop {
        let mut files = Vec::new();
        let mut rescan = false;
        // A change, or the tick, whichever comes first. The tick is short while the history is not settled.
        let settled = usage
            .lock()
            .is_ok_and(|u| u.version == shown_usage && !u.scanning);
        let tick = if settled && !recheck { TICK } else { QUICK };
        recheck = false;
        let woke = futures_lite::future::or(async { ready.readable().await.is_ok() }, async {
            async_io::Timer::after(tick).await;
            false
        })
        .await;
        if woke {
            async_io::Timer::after(SETTLE).await;
            let batch = watcher.read().map_err(|e| format!("inotify: {e}"))?;
            files = batch.files;
            rescan = batch.rescan;
        }
        let now = now_ms();
        if !files.is_empty() || rescan {
            // The history is brought up to date from the same logs.
            let _ = wake.send(());
        }
        if rescan {
            // New folders: watched now, and any log already in them is read.
            for dir in watcher.rescan() {
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    files.extend(entries.flatten().map(|e| e.path()));
                }
            }
        }
        let mut changes = Vec::new();
        for path in files {
            recheck |= path.starts_with(Agent::Claude.root(home));
            changes.extend(engine.changed(&path, now));
        }
        if let Some(reading) = statusline::poll(&limits_file, &mut limits_seen) {
            engine
                .tracker
                .note_windows(Agent::Claude, reading.at, None, &reading.windows());
        }
        engine.tracker.tidy(now);
        engine.forget_missing();

        let fresh = Snapshot::of(&engine.tracker.sessions(now), &engine.tracker.limits());
        // What changed, property by property: a listener is told only about the ones that did.
        let (working_moved, sessions_moved, limits_moved) = {
            let mut current = snapshot.lock().map_err(|_| "poisoned".to_owned())?;
            let moved = (
                current.working != fresh.working,
                current.sessions != fresh.sessions,
                current.limits != fresh.limits,
            );
            *current = fresh;
            moved
        };
        let fresh_extra = Extra::of(&engine.tracker.sessions(now), &engine.tracker.windows());
        let (projects_moved, windows_moved) = {
            let mut current = extra.lock().map_err(|_| "poisoned".to_owned())?;
            let moved = (
                current.projects != fresh_extra.projects,
                current.windows != fresh_extra.windows,
            );
            *current = fresh_extra;
            moved
        };
        let (usage_version, days_version, hours_version, scanning) = usage
            .lock()
            .map(|u| (u.version, u.days_version, u.hours_version, u.scanning))
            .map_err(|_| "poisoned".to_owned())?;
        let days_moved = days_version != shown_days;
        let hours_moved = hours_version != shown_hours;
        let scanning_moved = scanning != shown_scanning;
        (shown_usage, shown_days, shown_hours, shown_scanning) =
            (usage_version, days_version, hours_version, scanning);
        let emitter = iface.signal_emitter();
        for change in changes {
            match change {
                Change::Started { agent, session } => {
                    let _ = Agents::turn_started(emitter, agent.name(), &session).await;
                }
                Change::Finished {
                    agent,
                    session,
                    model,
                    duration_ms,
                    tokens,
                    kitchen,
                } => {
                    let _ = Agents::turn_finished(
                        emitter,
                        agent.name(),
                        &session,
                        &model,
                        duration_ms,
                        tokens.output,
                    )
                    .await;
                    if notice::should_notify(duration_ms, kitchen, settings) {
                        let due = burst.join(now_ms());
                        if let Ok(id) =
                            notice::send(&connection, agent, &model, duration_ms, tokens, due).await
                        {
                            burst.sent(id);
                        }
                    }
                }
                Change::Limit {
                    agent,
                    kind,
                    resets_at,
                } => {
                    let _ = Agents::limit_reached(emitter, agent.name(), &kind, resets_at).await;
                }
            }
        }
        let object = iface.get().await;
        if working_moved {
            let _ = object.working_changed(emitter).await;
        }
        if sessions_moved {
            let _ = object.sessions_changed(emitter).await;
        }
        if limits_moved {
            let _ = object.limits_changed(emitter).await;
        }
        if projects_moved {
            let _ = object.projects_changed(emitter).await;
        }
        if windows_moved {
            let _ = object.windows_changed(emitter).await;
        }
        if days_moved {
            let _ = object.usage_changed(emitter).await;
        }
        if hours_moved {
            let _ = object.hours_changed(emitter).await;
        }
        if scanning_moved {
            let _ = object.scanning_changed(emitter).await;
        }
    }
}

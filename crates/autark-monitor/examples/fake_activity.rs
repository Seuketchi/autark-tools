//! A stand-in for `autark-stats`' `org.autark.Stats1` for the look harness's shots of Activity: `fake_activity --private-bus`
//! serves six apps and one part of the desktop, whose processes have pids no machine has (above `pid_max`), so a Quit
//! or a Stop in a shot, by hand or by a script, reaches nothing real. It pairs with `tests/look/prep/ports.sh`, whose
//! made-up `/proc` tree (`AUTARK_PROC_ROOT`) holds the same pids. It refuses the live session's bus, where the real
//! service owns the name.

use autark_common::stats::{App, Cpu, Memory, Process, Rate, Snapshot};
use zbus::object_server::SignalEmitter;

const GIB: u64 = 1 << 30;
const PATH: &str = "/org/autark/Stats1";

struct Control;

#[zbus::interface(name = "org.autark.Stats1")]
impl Control {
    fn watch(&self, _interval_ms: u32) {}
    fn unwatch(&self) {}
    fn snapshot(&self) -> String {
        reading()
    }
    #[zbus(signal)]
    async fn updated(emitter: &SignalEmitter<'_>, snapshot: &str) -> zbus::Result<()>;
}

fn reading() -> String {
    let app = |id: &str, name: &str, pids: &[u32], cpu: f64, memory: u64| App {
        id: format!("/user.slice/user-1000.slice/user@1000.service/app.slice/app-{id}-1.scope"),
        name: name.into(),
        desktop_id: None,
        cpu,
        memory,
        disk: Rate::default(),
        watts: None,
        processes: pids
            .iter()
            .map(|pid| Process {
                pid: *pid,
                name: name.to_lowercase(),
                cpu: cpu / pids.len() as f64,
                memory: memory / pids.len() as u64,
            })
            .collect(),
    };
    let snapshot = Snapshot {
        time: 0,
        cpu: Cpu {
            total: 23.0,
            cores: vec![20.0, 30.0, 18.0, 24.0],
        },
        memory: Memory {
            total: 16 * GIB,
            used: 7 * GIB,
            available: 9 * GIB,
            swap_total: 0,
            swap_used: 0,
        },
        disk: Rate::default(),
        network: Rate::default(),
        power: None,
        battery: None,
        apps: vec![
            app(
                "firefox",
                "Firefox",
                &[9_000_001, 9_000_002],
                14.0,
                2 * GIB + GIB / 3,
            ),
            app("code", "Code", &[9_000_010], 6.0, GIB + GIB / 2),
            app("postgres", "PostgreSQL", &[9_000_020], 1.0, GIB / 3),
            app("syncthing", "Syncthing", &[9_000_030], 0.5, GIB / 8),
            app("kitty", "kitty", &[9_000_040], 0.4, GIB / 10),
            app("telegram", "Telegram", &[9_000_050], 0.2, GIB / 4),
            // A part of the desktop: listed by Activity, never offered by Force quit or Quit apps.
            App {
                id: "/user.slice/user-1000.slice/user@1000.service/app.slice/autark-bar.service"
                    .into(),
                ..app("autark-bar", "autark-bar", &[9_000_070], 0.3, GIB / 16)
            },
        ],
    };
    serde_json::to_string(&snapshot).unwrap_or_default()
}

fn main() {
    let private = std::env::args().any(|arg| arg == "--private-bus")
        && std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|address| {
            std::env::var("XDG_RUNTIME_DIR")
                .map_or(true, |runtime| !address.contains(&format!("{runtime}/bus")))
        });
    if !private {
        eprintln!(
            "fake_activity: refusing to run. It claims org.autark.Stats1, which the real service owns; start it inside the look harness and pass --private-bus."
        );
        std::process::exit(2);
    }
    let served = gtk::glib::MainContext::default().block_on(async {
        let connection = zbus::connection::Builder::session()
            .name("org.autark.Stats1")
            .serve_at(PATH, Control)
            .build()
            .await?;
        let emitter = SignalEmitter::new(&connection, PATH)?;
        loop {
            gtk::glib::timeout_future(std::time::Duration::from_secs(1)).await;
            let _ = Control::updated(&emitter, &reading()).await;
        }
        #[allow(unreachable_code)]
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_activity: {error}");
        std::process::exit(1);
    }
}

//! The automations daemon's state file for Fans & Automations' shots, rewritten as the daemon rewrites it, in the
//! harness's own runtime folder. `fake_settings_fans[-state] --private-bus`, the state one of: calm (every rule waiting),
//! `paused` (Cooler Boost was changed by hand), `off` (every rule off), `nohelper`.

#[path = "fake_settings_base.rs"]
#[allow(dead_code)]
mod base;

use std::time::Duration;

use autark_hw::rules::{Rule, State, Status, state_file};

fn main() -> std::io::Result<()> {
    base::private_bus_only("fake_settings_fans");
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or(std::io::ErrorKind::NotFound)?;
    let asked = std::env::args()
        .skip(1)
        .find(|argument| argument != "--private-bus")
        .unwrap_or_default();
    let status = |rule| match (asked.as_str(), rule) {
        ("off", _) => Status::Off,
        ("paused", Rule::Boost) => Status::Paused,
        ("nohelper", Rule::Boost | Rule::Cooler) => {
            Status::Unavailable("The hardware helper isn’t installed".to_owned())
        }
        _ => Status::Waiting,
    };
    let state = State(
        [
            Rule::Boost,
            Rule::Cooler,
            Rule::KeyboardIdle,
            Rule::Background,
        ]
        .map(|rule| (rule, status(rule)))
        .into_iter()
        .collect(),
    );
    let file = state_file(runtime.as_ref());
    std::fs::create_dir_all(file.parent().ok_or(std::io::ErrorKind::NotFound)?)?;
    loop {
        std::fs::write(&file, state.to_text())?;
        std::thread::sleep(Duration::from_secs(5));
    }
}

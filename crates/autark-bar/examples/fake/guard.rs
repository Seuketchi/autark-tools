//! The guard every fake service shares: it claims a name the real bar listens to, so it runs only on a private bus.

/// Whether the session bus is the live one: no address, or the user's own `$XDG_RUNTIME_DIR/bus`.
fn is_live_bus(address: Option<&str>, runtime_dir: Option<&str>) -> bool {
    let Some(address) = address else { return true };
    let Some(runtime_dir) = runtime_dir else {
        return false;
    };
    address.split(';').any(|part| {
        part.trim_end_matches('/')
            .contains(&format!("unix:path={runtime_dir}/bus"))
    })
}

/// Exits (status 2) unless `--private-bus` was passed and the session bus is not the live one. Returns the arguments.
pub fn private_bus_only(program: &str, claims: &str) -> Vec<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let private = args.iter().any(|a| a == "--private-bus");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    if !private || is_live_bus(address.as_deref(), runtime_dir.as_deref()) {
        eprintln!(
            "{program}: refusing to run. It claims {claims}, so on the live session the real bar would show something that \
             is not there. Start it inside `dbus-run-session` and pass --private-bus."
        );
        std::process::exit(2);
    }
    args
}

//! The guard of the stand-ins here: each claims a name the real desktop asks, so it runs only on a sandbox's own bus.

/// Exits (status 2) unless `--private-bus` was passed and the bus in `variable` is a socket under `/tmp`, as a private
/// `dbus-daemon`'s is. Returns the arguments.
pub fn private_bus_only(program: &str, claims: &str, variable: &str) -> Vec<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let private = args.iter().any(|a| a == "--private-bus");
    // Refused too: '..', which climbs out of /tmp, and a list of addresses, whose next one could be the real bus.
    let address = std::env::var(variable).unwrap_or_default();
    let inside =
        address.starts_with("unix:path=/tmp/") && !address.contains("..") && !address.contains(';');
    if !private || !inside {
        eprintln!(
            "{program}: refusing to run. It claims {claims}, which the real desktop asks. Start it with {variable} set \
             to a private bus under /tmp and pass --private-bus."
        );
        std::process::exit(2);
    }
    args
}

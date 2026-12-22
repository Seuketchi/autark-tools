//! `autark-manor`: the manor service (`org.autark.Manor1`), started by D-Bus when a widget asks for it. The
//! program's name is what `autark-accounts` knows it by.

use autark_manor::service::{self, Config};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !(args.is_empty() || args == ["daemon"]) {
        eprintln!("usage: autark-manor [daemon]");
        std::process::exit(2);
    }
    let result = async_io::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("the session bus: {err}"))?;
        service::run(connection, Config::default()).await
    });
    if let Err(err) = result {
        eprintln!("manor: {err}");
        std::process::exit(1);
    }
}

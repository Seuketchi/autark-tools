//! `autark-files-picker`: the file chooser other apps open, as xdg-desktop-portal's backend for it. The session bus
//! starts it when a dialog is asked for, and it ends by itself when none has been for a while (see
//! `picker::service`).
//!
//! ```text
//! autark-files-picker              serve the portal, until a minute has passed with nothing asked
//! autark-files-picker --idle MS    the same, with another wait in milliseconds
//! ```

use std::time::Duration;

use autark_files::picker::service;

fn main() -> gtk::glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let idle = match args[..] {
        [] => Some(service::IDLE),
        ["--idle", ms] => ms.parse().ok().map(Duration::from_millis),
        _ => None,
    };
    let Some(idle) = idle else {
        eprintln!("usage: autark-files-picker [--idle MILLISECONDS]");
        return gtk::glib::ExitCode::from(2);
    };
    service::run(idle)
}

//! `autark-airplane on [--yes] | off | status | keep | forget <radio>`: see the library for the two guards.
//! `revert <trial>` is what the timer runs, and `recover` what the login unit runs.

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use autark_airplane::{Airplane, Error, On, TRIAL_SECONDS};

const USAGE: &str = "usage: autark-airplane on [--yes] | off | status | keep | forget <radio>";
/// How long a unit waits for a radio that isn't there before it fails and is started again.
const MISSING_WAIT: Duration = Duration::from_secs(5 * 60);
const MISSING_LOOK: Duration = Duration::from_secs(10);

/// Not `println!`: after `on` over SSH the terminal can be gone, and that must not stop the program.
fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn complain(text: &str) {
    let _ = writeln!(std::io::stderr(), "autark-airplane: {text}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if !matches!(args[..], ["on"] | ["on", "--yes"] | ["off" | "status" | "keep" | "recover"] | ["revert" | "forget", _]) {
        complain(USAGE);
        return ExitCode::from(2);
    }
    let air = match Airplane::system() {
        Ok(air) => air,
        Err(error) => {
            complain(&error.to_string());
            return ExitCode::FAILURE;
        }
    };
    match run(&air, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Remote(why)) => {
            complain(&format!(
                "not turning airplane mode on: this looks like a remote session.\n  - {}\n\
                 If you go ahead you are cut off and can't run `autark-airplane keep`, so the radios come back after \
                 {} minutes. To do it anyway: autark-airplane on --yes",
                why.join("\n  - "),
                TRIAL_SECONDS / 60
            ));
            ExitCode::FAILURE
        }
        Err(error) => {
            complain(&error.to_string());
            ExitCode::FAILURE
        }
    }
}

fn run(air: &Airplane, args: &[&str]) -> Result<(), Error> {
    match args {
        ["revert", trial] => patiently(air, air.revert(trial))?,
        ["recover"] => patiently(air, air.recover())?,
        ["forget", radio] => {
            if !air.forget_radio(radio)? {
                return Err(Error::NotWaiting((*radio).to_owned()));
            }
            say(&format!("No longer waiting for {radio}."));
        }
        ["off"] => match air.off() {
            Ok(missing) => {
                say("Airplane mode is off.");
                if !missing.is_empty() {
                    say(&format!("Not there now, and switched on when back: {}", missing.join(", ")));
                }
            }
            Err(Error::NotOn) => say("Airplane mode is not on."),
            Err(error) => return Err(error),
        },
        _ => {
            // What is left over from before comes first. `status` fails if it can't be finished, so that the login unit
            // tries again; `on` and `keep` go on without it.
            let recovered = air.recover();
            if matches!(recovered, Ok(true)) {
                say("Radios that airplane mode left off are switched back.");
            }
            match args {
                ["status"] => {
                    status(air)?;
                    recovered?;
                }
                ["keep"] => {
                    air.keep()?;
                    say("Airplane mode stays on. To end it: autark-airplane off");
                }
                _ => on(air, args.contains(&"--yes"))?,
            }
        }
    }
    Ok(())
}

/// The units are started again seconds after they fail, which suits a radio that would not switch. With only radios
/// that aren't there left, this fails later, or as soon as one shows.
fn patiently(air: &Airplane, result: Result<bool, Error>) -> Result<(), Error> {
    if let Err(Error::Missing(names)) = &result
        && std::env::var_os("AUTARK_AIRPLANE_ROOT").is_none()
    {
        air.wait_for_radios(names, MISSING_WAIT, MISSING_LOOK);
    }
    result.map(drop)
}

fn on(air: &Airplane, confirmed: bool) -> Result<(), Error> {
    // Said before anything goes: afterwards there may be nobody to read it.
    if !air.status()?.on || air.radios()?.iter().any(|radio| !radio.soft_blocked) {
        say(&air.drops());
    }
    match air.on(confirmed)? {
        On::Armed => say(&format!(
            "Airplane mode is on. The radios come back in {} minutes unless you run: autark-airplane keep",
            TRIAL_SECONDS / 60
        )),
        On::Already => {
            say("Airplane mode is on already.");
            status(air)?;
        }
    }
    Ok(())
}

fn status(air: &Airplane) -> Result<(), Error> {
    let status = air.status()?;
    say(&match (status.on, status.trial_left) {
        (false, _) => "Airplane mode: off".to_owned(),
        (true, Some(left)) => format!("Airplane mode: on, reverts in {left} s unless kept"),
        (true, None) => "Airplane mode: on".to_owned(),
    });
    if !status.pending.is_empty() {
        say(&format!("Waiting to switch back on: {}", status.pending.join(", ")));
        say("Gone for good? autark-airplane forget <radio>");
    }
    for radio in air.radios()? {
        let state = match (radio.hard_blocked, radio.soft_blocked) {
            (true, _) => "off (hardware switch)",
            (false, true) => "off",
            (false, false) => "on",
        };
        say(&format!("  {} ({}): {state}", radio.label(), radio.name));
    }
    Ok(())
}

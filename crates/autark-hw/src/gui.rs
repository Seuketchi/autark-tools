//! `autark-hw` with no command. What the Hardware window had is in Settings now: the devices, their drivers and what
//! needs attention are System's Hardware page, so this starts Settings there.

use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

fn settings() -> Command {
    let mut command = Command::new("autark-settings");
    command.arg("hardware");
    command
}

pub fn run() -> ExitCode {
    // Takes this process's place, and returns only if it couldn't.
    let error = settings().exec();
    eprintln!("hardware: starting autark-settings: {error}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_on_its_own_opens_the_hardware_page() {
        let command = super::settings();
        assert_eq!(command.get_program(), "autark-settings");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["hardware"]);
    }
}

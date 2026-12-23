//! The dead man's switch: something that runs `autark-airplane revert <trial>` later.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;

pub trait Timer {
    /// Returns `Ok` only once the revert is certain to run: nothing is blocked otherwise.
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()>;
    fn disarm(&self, trial: &str);
}

/// A transient timer of the user's systemd (`systemd-run --user`), which runs with no session or program of ours left.
pub struct SystemdTimer {
    program: PathBuf,
}

impl SystemdTimer {
    pub(crate) fn new() -> SystemdTimer {
        SystemdTimer { program: program() }
    }

    fn arguments(&self, trial: &str, seconds: u64) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "--user",
            "--quiet",
            "--collect",
            &format!("--unit={}", unit(trial)),
            &format!("--on-active={seconds}"),
            "--timer-property=AccuracySec=1s",
            // A revert that fails (a radio that is not back yet) is tried again.
            "--property=Restart=on-failure",
            "--property=RestartSec=10",
            "--",
        ]
        .map(str::to_owned)
        .into();
        arguments.extend([self.program.display().to_string(), "revert".to_owned(), trial.to_owned()]);
        arguments
    }
}

impl Timer for SystemdTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        let output = Command::new("systemd-run").args(self.arguments(trial, seconds)).output()?;
        if output.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(text.lines().next().unwrap_or("systemd-run failed").to_owned()))
    }

    fn disarm(&self, trial: &str) {
        // One that is left running finds its trial gone and does nothing, so a failure here needs no report.
        let _ = Command::new("systemctl")
            .args(["--user", "--quiet", "stop", &format!("{}.timer", unit(trial))])
            .output();
    }
}

fn unit(trial: &str) -> String {
    format!("autark-airplane-revert-{trial}")
}

/// The command line program, also when the caller is another of ours (the bar, Settings): it is installed beside them.
fn program() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name("autark-airplane"));
    beside.filter(|path| path.is_file()).unwrap_or_else(|| "autark-airplane".into())
}

/// For a fake laptop (`AUTARK_AIRPLANE_ROOT`): writes down what it was asked, and runs nothing.
pub struct FileTimer(pub PathBuf);

impl FileTimer {
    fn note(&self, line: String) -> io::Result<()> {
        let mut file = OpenOptions::new().create(true).append(true).open(&self.0)?;
        writeln!(file, "{line}")
    }
}

impl Timer for FileTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        self.note(format!("arm {trial} {seconds}"))
    }

    fn disarm(&self, trial: &str) {
        let _ = self.note(format!("disarm {trial}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_is_asked_for_a_one_shot_revert_that_is_retried() {
        let timer = SystemdTimer { program: "/usr/bin/autark-airplane".into() };
        assert_eq!(
            timer.arguments("7-42", 120).join(" "),
            "--user --quiet --collect --unit=autark-airplane-revert-7-42 --on-active=120 --timer-property=AccuracySec=1s \
             --property=Restart=on-failure --property=RestartSec=10 -- /usr/bin/autark-airplane revert 7-42"
        );
    }
}

//! Keeps the machine from sleeping on idle for a while: `autark-keep-awake <seconds | until HH:MM>`. It holds a
//! logind `idle:sleep` inhibitor (mode `block`) for that long, then exits, and the inhibitor goes with it. A
//! SIGINT or SIGTERM releases it early. `until HH:MM` means today's HH:MM, or tomorrow's if that has passed.
//!
//! It also ends, releasing the inhibitor the same way, when the process that started it ends (the kernel sends it
//! SIGTERM, see [`die_with_parent`]), so a bar that crashes doesn't leave the machine awake for hours. The signal
//! is tied to the thread that started it, so the starter has to be a thread that lives as long as the process.

use futures_util::StreamExt;
use futures_util::future::select;

use rustix::process::{Pid, Signal, getppid, set_parent_process_death_signal};

const USAGE: &str = "usage: autark-keep-awake <seconds | until HH:MM>";

/// What the arguments asked for, before the clock is read.
#[derive(Debug, PartialEq)]
enum Plan {
    /// Hold for this many seconds.
    For(u64),
    /// Hold until this time of day, in seconds since local midnight.
    Until(u64),
}

const DAY: u64 = 24 * 60 * 60;

/// Reads the arguments after the program name. Bad input is a usage error.
fn parse_args(args: &[&str]) -> Result<Plan, String> {
    match args {
        [seconds] => match seconds.parse::<u64>() {
            Ok(0) | Err(_) => Err(format!("not a positive number of seconds: {seconds:?}")),
            Ok(seconds) => Ok(Plan::For(seconds)),
        },
        ["until", time] => parse_clock(time).map(Plan::Until),
        _ => Err("expected seconds or `until HH:MM`".to_string()),
    }
}

/// `H:MM` or `HH:MM` on the 24-hour clock, as seconds since midnight.
fn parse_clock(text: &str) -> Result<u64, String> {
    let bad = || format!("not a time as HH:MM: {text:?}");
    let (hour, minute) = text.split_once(':').ok_or_else(bad)?;
    let digits = |part: &str, max_len: usize| {
        (!part.is_empty() && part.len() <= max_len && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u64>().ok())
            .flatten()
    };
    let hour = digits(hour, 2).filter(|hour| *hour < 24).ok_or_else(bad)?;
    let minute = digits(minute, 2)
        .filter(|minute| *minute < 60)
        .ok_or_else(bad)?;
    Ok(hour * 3600 + minute * 60)
}

/// How long to hold: a fixed span, or the time until the next `target` after `now` (both seconds since
/// midnight). A target that is now or already past means tomorrow's.
fn hold_seconds(plan: &Plan, now: u64) -> u64 {
    match *plan {
        Plan::For(seconds) => seconds,
        Plan::Until(target) if target > now => target - now,
        Plan::Until(target) => DAY - now + target,
    }
}

/// The local time of day in seconds since midnight, read from `date`, which knows the time zone.
fn local_seconds_of_day() -> Result<u64, String> {
    let output = std::process::Command::new("date")
        .arg("+%H:%M:%S")
        .output()
        .map_err(|error| format!("cannot read the time: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim();
    let (clock, _seconds) = text
        .rsplit_once(':')
        .ok_or_else(|| format!("odd time from date: {text:?}"))?;
    parse_clock(clock)
}

/// Whether the parent has changed since `before`: a process whose parent exits is handed to another (init or a
/// subreaper), so a different parent now means the original one is gone.
fn orphaned(before: Option<Pid>, now: Option<Pid>) -> bool {
    before != now
}

/// Asks the kernel to send SIGTERM when the parent exits. The parent may already have gone between the process
/// starting and the request (then no signal will ever come), so the parent is read before and after, and a change is
/// an error.
fn die_with_parent() -> Result<(), String> {
    let parent = getppid();
    set_parent_process_death_signal(Some(Signal::TERM))
        .map_err(|error| format!("cannot follow the parent's death: {error}"))?;
    if orphaned(parent, getppid()) {
        return Err("the process that started it has already ended".to_string());
    }
    Ok(())
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<zbus::OwnedFd>;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let plan = match parse_args(&args) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("autark-keep-awake: {error}\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = die_with_parent() {
        eprintln!("autark-keep-awake: {error}");
        std::process::exit(1);
    }
    let seconds = match &plan {
        Plan::For(seconds) => *seconds,
        Plan::Until(_) => match local_seconds_of_day() {
            Ok(now) => hold_seconds(&plan, now),
            Err(error) => {
                eprintln!("autark-keep-awake: {error}");
                std::process::exit(1);
            }
        },
    };
    if let Err(error) = async_io::block_on(hold(seconds)) {
        eprintln!("autark-keep-awake: {error}");
        std::process::exit(1);
    }
}

/// Holds the inhibitor for `seconds`, or until SIGINT or SIGTERM, then releases it.
async fn hold(seconds: u64) -> Result<(), String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| format!("no system bus: {error}"))?;
    let manager = ManagerProxy::new(&connection)
        .await
        .map_err(|error| format!("no logind: {error}"))?;
    let inhibitor = manager
        .inhibit(
            "idle:sleep",
            "autark-keep-awake",
            "Kept awake on request",
            "block",
        )
        .await
        .map_err(|error| format!("cannot inhibit sleep: {error}"))?;
    println!("autark-keep-awake: keeping awake for {seconds} s");

    let mut signals =
        async_signal::Signals::new([async_signal::Signal::Term, async_signal::Signal::Int])
            .map_err(|error| format!("signals: {error}"))?;
    let timer = async_io::Timer::after(std::time::Duration::from_secs(seconds));
    let stop = std::pin::pin!(signals.next());
    let _ = select(timer, stop).await;

    // Closing the descriptor is what releases the inhibitor.
    drop(inhibitor);
    println!("autark-keep-awake: released");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_parent_means_the_old_one_is_gone() {
        let pid = |n| Pid::from_raw(n);
        assert!(!orphaned(pid(500), pid(500)));
        assert!(orphaned(pid(500), pid(1)));
        assert!(orphaned(pid(500), None));
    }

    #[test]
    fn the_parents_death_is_asked_to_send_sigterm() {
        assert_eq!(rustix::process::parent_process_death_signal(), Ok(None));
        die_with_parent().unwrap();
        assert_eq!(
            rustix::process::parent_process_death_signal(),
            Ok(Some(Signal::TERM))
        );
        // The test's own thread, left as it was found.
        set_parent_process_death_signal(None).unwrap();
    }

    #[test]
    fn keep_awake_takes_a_number_of_seconds() {
        assert_eq!(parse_args(&["90"]), Ok(Plan::For(90)));
        assert_eq!(parse_args(&["1"]), Ok(Plan::For(1)));
    }

    #[test]
    fn keep_awake_takes_until_a_clock_time() {
        assert_eq!(
            parse_args(&["until", "14:30"]),
            Ok(Plan::Until(14 * 3600 + 30 * 60))
        );
        assert_eq!(
            parse_args(&["until", "7:05"]),
            Ok(Plan::Until(7 * 3600 + 5 * 60))
        );
        assert_eq!(parse_args(&["until", "00:00"]), Ok(Plan::Until(0)));
        assert_eq!(
            parse_args(&["until", "23:59"]),
            Ok(Plan::Until(23 * 3600 + 59 * 60))
        );
    }

    #[test]
    fn keep_awake_rejects_bad_input_as_usage_errors() {
        for args in [
            vec![],
            vec!["0"],
            vec!["-5"],
            vec!["ten"],
            vec!["1.5"],
            vec!["until"],
            vec!["until", "14"],
            vec!["until", "24:00"],
            vec!["until", "12:60"],
            vec!["until", "1:2:3"],
            vec!["until", "ab:cd"],
            vec!["until", "+1:00"],
            vec!["until", "14:30", "extra"],
            vec!["forever"],
        ] {
            assert!(parse_args(&args).is_err(), "accepted {args:?}");
        }
    }

    #[test]
    fn keep_awake_holds_a_fixed_span_regardless_of_the_clock() {
        assert_eq!(hold_seconds(&Plan::For(90), 12 * 3600), 90);
    }

    #[test]
    fn keep_awake_until_today_is_the_gap_from_now() {
        assert_eq!(hold_seconds(&Plan::Until(14 * 3600), 13 * 3600), 3600);
    }

    #[test]
    fn keep_awake_until_a_past_time_is_tomorrow() {
        // 13:00 now, target 12:00: 23 hours to go.
        assert_eq!(hold_seconds(&Plan::Until(12 * 3600), 13 * 3600), 23 * 3600);
    }

    #[test]
    fn keep_awake_until_the_present_moment_is_tomorrow_not_zero() {
        assert_eq!(hold_seconds(&Plan::Until(13 * 3600), 13 * 3600), DAY);
    }
}

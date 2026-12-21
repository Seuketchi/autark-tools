//! One 12- or 24-hour setting for every app. Settings > Date & Time writes the top bar's `clock_format` in `bar.toml`;
//! a format that shows a 12-hour hour (`%I`, `%l`) or AM/PM (`%p`) means every time on screen reads 12-hour.

use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Bar {
    clock_format: String,
}

/// Whether the owner chose the 12-hour clock. The file is read again at most every two seconds, so a long list can ask
/// for every row and a change in Settings still shows soon.
pub fn twelve() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static READ: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut read = READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, twelve)) = *read
        && at.elapsed() < Duration::from_secs(2)
    {
        return twelve;
    }
    let twelve = is_twelve(&crate::config::load::<Bar>("bar").clock_format);
    *read = Some((Instant::now(), twelve));
    twelve
}

/// Whether a strftime format reads 12-hour.
pub fn is_twelve(format: &str) -> bool {
    ["%I", "%-I", "%l", "%-l", "%p", "%P"]
        .iter()
        .any(|mark| format.contains(mark))
}

/// The hour and minute as a strftime pattern (chrono's and GLib's both read it): `7:05 PM` or `19:05`.
pub fn pattern(twelve: bool) -> &'static str {
    if twelve { "%-I:%M %p" } else { "%H:%M" }
}

/// `hour:minute` (0-23, 0-59) as the setting shows it: `7:05 AM`, `12:30 PM` or `07:05`.
pub fn hm(hour: u32, minute: u32, twelve: bool) -> String {
    if !twelve {
        return format!("{hour:02}:{minute:02}");
    }
    let shown = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    let half = if hour < 12 { "AM" } else { "PM" };
    format!("{shown}:{minute:02} {half}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_formats_settings_writes_say_which_clock() {
        assert!(is_twelve("%a %-d %b  %-I:%M %p"));
        assert!(!is_twelve("%a %-d %b  %H:%M"));
        assert!(!is_twelve(""));
    }

    #[test]
    fn hours_read_as_the_setting_says() {
        assert_eq!(hm(7, 5, false), "07:05");
        assert_eq!(hm(19, 5, false), "19:05");
        assert_eq!(hm(7, 5, true), "7:05 AM");
        assert_eq!(hm(19, 5, true), "7:05 PM");
        assert_eq!(hm(0, 0, true), "12:00 AM");
        assert_eq!(hm(12, 30, true), "12:30 PM");
        assert_eq!(pattern(true), "%-I:%M %p");
        assert_eq!(pattern(false), "%H:%M");
    }
}

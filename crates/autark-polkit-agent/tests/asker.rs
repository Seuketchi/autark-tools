//! Which program the dialog says is asking, from the details polkitd passes with each authentication.

use std::collections::HashMap;

use autark_polkit_agent::agent::asker;

fn details(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn none(_: u32) -> Option<String> {
    None
}

#[test]
fn pkexec_names_its_command_line() {
    let details = details(&[
        ("program", "/usr/bin/apt"),
        ("command_line", "/usr/bin/apt install foo"),
        ("polkit.subject-pid", "4242"),
    ]);
    assert_eq!(
        asker(&details, none).as_deref(),
        Some("/usr/bin/apt install foo")
    );
}

#[test]
fn a_bus_caller_is_named_by_its_process() {
    let details = details(&[("polkit.subject-pid", "4242"), ("polkit.caller-pid", "17")]);
    let name = |pid| (pid == 4242).then(|| "autark-settings".to_owned());
    assert_eq!(
        asker(&details, name).as_deref(),
        Some("autark-settings (process 4242)")
    );
}

#[test]
fn the_caller_is_used_when_the_subject_has_no_name() {
    let details = details(&[("polkit.subject-pid", "4242"), ("polkit.caller-pid", "17")]);
    let name = |pid| (pid == 17).then(|| "nm-applet".to_owned());
    assert_eq!(
        asker(&details, name).as_deref(),
        Some("nm-applet (process 17)")
    );
}

#[test]
fn nothing_known_says_nothing() {
    assert_eq!(asker(&details(&[]), none), None);
    assert_eq!(asker(&details(&[("polkit.subject-pid", "x")]), none), None);
}

#[test]
fn control_characters_and_length_are_tamed() {
    let long = format!("evil\nline\u{202e}{}", "a".repeat(300));
    let shown = asker(&details(&[("command_line", &long)]), none).unwrap();
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    assert!(!shown.contains('\u{202e}'), "{shown:?}");
    assert!(shown.chars().count() <= 121, "{}", shown.chars().count());
    assert!(shown.starts_with("evil line"));
}

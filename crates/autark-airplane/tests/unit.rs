//! The login unit that reverts after a reboot (`data/`): what it must hold to do that.

const UNIT: &str = include_str!("../data/autark-airplane.service");

#[test]
fn the_login_unit_reverts_without_a_graphical_session_and_never_gives_up() {
    let lines: Vec<&str> = UNIT.lines().filter(|line| !line.starts_with('#')).collect();
    for wanted in [
        "WantedBy=default.target",
        "StartLimitIntervalSec=0",
        "Restart=on-failure",
        "ExecStart=/usr/bin/autark-airplane recover",
    ] {
        assert!(lines.contains(&wanted), "{wanted}");
    }
    assert!(!lines.iter().any(|line| line.contains("graphical-session")), "{lines:?}");
    // It can wait minutes for a radio, and `default.target` must not wait with it.
    assert!(!lines.contains(&"Type=oneshot"), "{lines:?}");
}

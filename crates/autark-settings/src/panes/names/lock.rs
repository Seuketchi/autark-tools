//! What search and the shell are told about the Lock & Privacy page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Fingerprints", &[]),
        ("Lock screen", &[]),
        ("Password", &[]),
        ("Fingerprint for sudo", &[]),
        ("Lock before the laptop sleeps", &[]),
        ("Unlock the screen with a fingerprint", &[]),
        ("Use a fingerprint for sudo", &[]),
        ("Lock when idle for", &[]),
        ("Lock after the screen turns off", &[]),
        ("Show notification text on the lock screen", &[]),
    ],
    also: &["Sign in", "Screen lock", "Lock on sleep"],
    kept: Some(
        "a fingerprint being enrolled is a task on this copy that holds the sensor until it is done",
    ),
    ..Names::NONE
};

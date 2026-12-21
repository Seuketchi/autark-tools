//! `main` wraps the boot in `catch_unwind` because PID 1 must never panic (that is a kernel panic): it turns a panic into a
//! message and a restart. With `panic = "abort"` that does nothing, so no profile or build flag may set it.

use std::path::Path;

fn read(relative: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_default()
}

#[test]
fn no_profile_or_flag_aborts_on_panic() {
    for file in [
        "Cargo.toml",
        "../../Cargo.toml",
        "../../.cargo/config.toml",
        ".cargo/config.toml",
    ] {
        for line in read(file).lines() {
            let line: String = line
                .split('#')
                .next()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
                .collect();
            assert!(
                !line.contains("panic=abort") && !line.contains("panic=immediate-abort"),
                "{file} sets panic to abort: {line}"
            );
        }
    }
}

#[test]
fn the_workspace_manifest_is_where_the_test_looks() {
    // If the layout moves, the test above would pass by reading nothing.
    assert!(read("../../Cargo.toml").contains("[workspace]"));
}

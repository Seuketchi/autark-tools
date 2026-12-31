//! The shortcuts Wayfire is set to answer, as the sheet lists them: one shared list (`autark_common::shortcuts`, which
//! Settings > Keyboard edits too), read from `wayfire.ini`. What the sheet shows is tested here against the
//! `wayfire.ini` Autark ships.

pub use autark_common::shortcuts::{Row, caps, grouped, path, rows};

#[cfg(test)]
mod tests {
    use autark_common::shortcuts::{Row, rows_with};

    /// The `wayfire.ini` autark ships (`config/wayfire/wayfire.ini` at the integration ref cf47a0d), as it was when the
    /// labels were written.
    const SHIPPED: &str = include_str!("../tests/fixtures/wayfire.ini");

    fn shipped() -> Vec<Row> {
        // Every program is there: what's missing from a laptop is not what the file ships.
        rows_with(SHIPPED, &|_| true)
    }

    fn find<'a>(rows: &'a [Row], group: &str, label: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.group == group && row.label == label)
            .unwrap_or_else(|| panic!("no {group} / {label}"))
    }

    fn keys(row: &Row) -> Vec<&str> {
        row.slots().map(|(.., slot)| slot.combo.as_str()).collect()
    }

    #[test]
    fn the_islands_shortcuts_are_named_for_the_page_they_open() {
        let rows = shipped();
        let island: Vec<(&str, &str)> = rows
            .iter()
            .filter(|row| row.group == "Island" && row.is_set())
            .map(|row| (row.label.as_str(), keys(row)[0]))
            .collect();
        assert_eq!(
            island,
            [
                ("Controls", "<super> <alt> KEY_C"),
                ("Volume mixer", "<super> <alt> KEY_V"),
                ("Now Playing", "<super> <alt> KEY_M"),
                ("Clipboard", "<super> <alt> KEY_B"),
                ("Recent captures", "<super> <alt> KEY_S"),
                ("Files", "<super> <alt> KEY_F"),
                ("System", "<super> <alt> KEY_I"),
                ("Tools", "<super> <alt> KEY_T"),
                ("Notifications", "<super> <alt> KEY_N"),
                ("Timer", "<super> <alt> KEY_R"),
                ("Camera mirror", "<super> <alt> KEY_W"),
                ("Downloads", "<super> <alt> KEY_D"),
                ("Scratchpad", "<super> <alt> KEY_P"),
                ("AI Agents", "<super> <alt> KEY_G"),
            ]
        );
    }

    #[test]
    fn nothing_the_shipped_config_binds_is_left_under_its_command_line() {
        let rows = shipped();
        let other: Vec<&str> = rows
            .iter()
            .filter(|row| row.group == "Other")
            .map(|row| row.label.as_str())
            .collect();
        assert!(other.is_empty(), "named by their command line: {other:?}");
        let raw: Vec<&str> = rows
            .iter()
            .map(|row| row.label.as_str())
            .filter(|label| label.contains("gdbus") || label.contains("--method"))
            .collect();
        assert!(raw.is_empty(), "a raw bus call is a label: {raw:?}");
    }

    #[test]
    fn super_on_its_own_and_the_grid_are_listed() {
        let rows = shipped();
        // #77 (S39): the sheet left out Super, the overview.
        assert_eq!(
            keys(find(&rows, "Windows", "Overview of windows")),
            ["<super>"]
        );
        assert_eq!(
            keys(find(
                &rows,
                "Windows",
                "Overview of every workspace's windows"
            )),
            ["<super> <shift> KEY_TAB"]
        );
        // Every slot of the grid, not the four that were named.
        for (label, combo) in [
            ("Tile left", "<super> KEY_LEFT"),
            ("Tile right", "<super> KEY_RIGHT"),
            ("Tile top", "<super> KEY_KP8"),
            ("Tile bottom", "<super> KEY_KP2"),
            ("Tile top left", "<super> KEY_KP7"),
            ("Tile top right", "<super> KEY_KP9"),
            ("Tile bottom left", "<super> KEY_KP1"),
            ("Tile bottom right", "<super> KEY_KP3"),
        ] {
            assert_eq!(keys(find(&rows, "Windows", label))[0], combo, "{label}");
        }
        assert_eq!(
            keys(find(&rows, "Windows", "Move a window (drag)")),
            ["<super> BTN_LEFT"]
        );
        assert_eq!(
            keys(find(&rows, "Workspaces", "Overview of workspaces")),
            ["<super> KEY_TAB"]
        );
    }

    #[test]
    fn the_shipped_terminal_the_switcher_and_the_osd_keys_have_their_names() {
        let rows = shipped();
        let has = |group: &str, label: &str| keys(find(&rows, group, label));
        assert_eq!(
            has("Apps", "Terminal"),
            ["<super> KEY_ENTER", "<ctrl> <alt> KEY_T"]
        );
        assert_eq!(has("Apps", "Drop-down terminal"), ["<super> KEY_GRAVE"]);
        assert_eq!(has("Apps", "Activity"), ["<ctrl> <shift> KEY_ESC"]);
        assert_eq!(has("Apps", "Force quit"), ["<ctrl> <alt> KEY_ESC"]);
        assert_eq!(has("Windows", "Next app"), ["<alt> KEY_TAB"]);
        assert_eq!(
            has("Windows", "Previous window of the app"),
            ["<alt> <shift> KEY_GRAVE"]
        );
        assert_eq!(has("Sound and display", "Volume up"), ["KEY_VOLUMEUP"]);
        assert_eq!(has("Sound and display", "Dimmer"), ["KEY_BRIGHTNESSDOWN"]);
        assert_eq!(
            has("Sound and display", "Mute the microphone"),
            ["KEY_MICMUTE"]
        );
        assert_eq!(
            has("System", "Notification centre"),
            ["<super> <shift> KEY_N"]
        );
    }

    #[test]
    fn the_shipped_file_has_no_clash_and_every_binding_is_the_default() {
        let rows = shipped();
        let clashing: Vec<(&str, Vec<String>)> = rows
            .iter()
            .filter(|row| !row.clashes().is_empty())
            .map(|row| (row.label.as_str(), row.clashes()))
            .collect();
        assert!(clashing.is_empty(), "{clashing:?}");
        let changed: Vec<&str> = rows
            .iter()
            .filter(|row| !row.at_default())
            .map(|row| row.label.as_str())
            .collect();
        // The grid is what the shipped file lacks (below); nothing else is other than the table says.
        assert_eq!(
            changed,
            ["All Island pages"],
            "the table's defaults drifted from the shipped file"
        );
    }

    #[test]
    fn what_the_shipped_file_still_lacks_is_the_islands_grid() {
        // I34 (#80): the bus has `ShowGrid` and no key opens it. The line to add to the shipped `[command]` is
        // `binding_autark_island_grid = <super> <alt> KEY_SPACE` with `command_autark_island_grid` as `grid.command`.
        let rows = shipped();
        let unset: Vec<&str> = rows
            .iter()
            .filter(|row| !row.is_set())
            .map(|row| row.label.as_str())
            .collect();
        // The quick switcher ships off (`activate = none`), which is a choice, not a gap.
        assert_eq!(unset, ["All Island pages", "Quick window switch"]);
        let grid = &find(&rows, "Island", "All Island pages").ways[0];
        assert_eq!(grid.option, "command/binding_autark_island_grid");
        assert_eq!(grid.default.as_deref(), Some("<super> <alt> KEY_SPACE"));
    }

    #[test]
    fn only_what_cannot_work_is_marked_missing() {
        let rows = shipped();
        let marked: Vec<(&str, &str)> = rows
            .iter()
            .filter_map(|row| Some((row.label.as_str(), row.missing()?)))
            .collect();
        assert_eq!(marked, [("Fisheye", "Wayfire's fisheye plugin isn't on")]);
    }
}

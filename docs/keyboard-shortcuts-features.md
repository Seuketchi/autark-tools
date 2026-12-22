# Keyboard shortcuts

One list of every shortcut Wayfire answers, shared by the shortcut sheet (`autark-keys`, Super+/) and Settings > Keyboard.
It lives in `crates/autark-common/src/shortcuts.rs` and is read from `~/.config/wayfire.ini`, so a change made in Settings
or by hand shows as it is.

- **The sheet** lists what is set, with search, and marks the same keys on two things ("Super+E is also Files") and a
  program or plugin that isn't there ("Does nothing: ...").
- **Settings > Keyboard** lists every shortcut, set or not. Click a set of keys to change it (or turn it off); `+` adds
  another way to do it; Reset brings back the keys the shipped `wayfire.ini` has; "Add a shortcut..." runs a command of
  your own. Keys something else has are named, with an offer to take them.
- Super on its own (the overview), the grid's eight slots, and the mouse ones (Super+drag, the cube) are shortcuts too;
  they're captured by holding the modifiers and clicking, or by pressing a modifier and letting go.
- A command of your own can't hold `#` or `\`: `wayfire.ini` would read them as a comment or a line that goes on.
- The table of names and shipped keys (`KNOWN`) is checked against the shipped file by the tests in
  `crates/autark-keys/src/shortcuts.rs` (fixture: `crates/autark-keys/tests/fixtures/wayfire.ini`).

## Change the shipped `wayfire.ini` needs (integration repo, `config/wayfire/wayfire.ini`)

I34 (#80): the Island has `ShowGrid` on its bus and no key opens it. Add to `[command]`, beside the other
`binding_autark_island_*` lines:

```ini
binding_autark_island_grid = <super> <alt> KEY_SPACE
command_autark_island_grid = gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.ShowGrid
```

Until it is there, Settings lists "All Island pages" as not set, with a Set button and Reset to Super+Alt+Space.

`[fisheye]` is in the shipped file but `fisheye` isn't in `[core] plugins` (the plugin isn't installed), so the sheet marks
it "Does nothing". Remove the section or add the plugin.

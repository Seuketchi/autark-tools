# The Command Bar: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a command bar that finds windows, files, emoji, unit
conversions and text snippets, beside apps and the clipboard. The owner wants our launcher to do the same. This file is the list,
written from the owner's description: **nothing here is its code, its wording or its assets**.

## 1. What the reference does

- **Windows:** type a title or app, pick one, and it comes to the front.
- **Files by name** under the home folder.
- **Emoji** by name, picked and pasted.
- **Unit conversion** typed as a sentence.
- **Text snippets** with the date, the time and the clipboard filled in, pasted on pick.
- The apps, the clipboard history and the system actions it already had.

## 2. What we build, and where it lives

All in `crates/autark-launcher/src/`; the launcher's own apps, recent files, actions, clipboard history (Super+V) are
as they were.

| Result | Where | How it is found |
|---|---|---|
| Windows | `windows.rs` | Wayfire's IPC socket (`window-rules/list-views`, the `ipc` and `ipc-rules` plugins), read **once as the launcher opens**; picking one calls `window-rules/focus-view` |
| Files | `finder.rs` | a breadth-first walk of `$HOME` **when something is typed**, on a thread of its own: 7 levels deep, 150 000 entries, 400 ms at most; ended by the next keystroke or when the launcher hides. Recent files still come first |
| Emoji | `emoji.rs` | a table of ~600 common ones with our own short names; every typed word has to start a name word, and the commonest come first |
| Conversion | `convert.rs` | `5 km in mi`, `100 f to c`, `2 cups ml`: length, mass, volume, area, time, speed, data and temperature |
| Snippets | `snippets.rs` | `~/.config/autark/snippets.toml`, read as the launcher opens |

`snippets.toml`:

```toml
[[snippet]]
name = "Email sign-off"
keyword = "sig"            # optional: typing it finds the snippet
text = "Best regards,\nAda"

[[snippet]]
name = "Meeting notes"
text = "Notes for {date} at {time}\n\nQuoted: {clipboard}"
```

`{date}` is `2026-11-03`, `{time}` is `18:59`, `{clipboard}` is the text last copied; other braces stay as typed.

## 3. Interactions

- Results are in groups: Conversion (or a sum's answer), Applications, Windows, Snippets, Files, Actions, then Emoji. A word an
  action starts with ("lock", "sleep", "reboot") puts Actions right after Conversion, so Enter does what it says. A group with nothing
  to show is left out, and under Frost each kind has its chip.
- **Restart, Shut down and Log out ask.** The first Enter changes the row to "Press Enter again to …"; typing anything puts it
  back. `autark-launcher --power` opens the launcher with "Log out" typed (bind Super+Esc to it).
- **The selection stays on its item** when files found late are put above it.
- **A window** says "↵ switch": the launcher closes, then the window is focused.
- **A conversion** says "↵ copy": its answer goes on the clipboard.
- **An emoji or a snippet** goes on the clipboard and is pasted into the window you came from, with Ctrl+V typed by `wtype` **when
  it is installed** (Ctrl+Shift+V when the window used last is a terminal). Without it the row says "↵ copy" and the paste is
  yours to make.
- **Files** open in their app, folders in the file manager.
- **One letter** matches only the start of a name, a word of it, or a snippet's keyword typed whole; two or more find the rest.
- **Free when idle.** Nothing is watched or polled while the launcher is hidden. The window list and the snippets are read at
  opening, the file walk runs only for a typed name and is cancelled when the name changes or the launcher hides, and what it
  found is dropped.

## 4. Under Frost: the field is the Island

Linen keeps its panel. Under Frost the launcher takes the Island's place (`docs/design/macos-look.md`):

- **The field** is a solid black capsule, 640 x 56 with a 28 px corner, centred, 4 px from the top of the screen and over
  the bar. It holds the search sign and what is typed, in white, with a mint caret. It grows from the Island at rest
  (72 x 24) as it opens and shrinks back as it closes, on the shell's springs; with reduced motion it jumps. The surface is
  sized once, so nothing is resized while it grows.
- **The Island** is asked for quiet as the launcher opens (`org.autark.Island1.Quiet`), so that no card, strip or banner
  shows round the field, and let go once the field has gone. It also lets go if the launcher leaves the bus. With no bar
  running there is nothing to ask.
- **The results** are a pane of glass 8 px under the field and as wide, there only when there is something to list: an
  empty field is the capsule alone. Each result is one line, its detail at the right, and the selected one has its
  **Enter** box. Copy, paste, switch and "again" are still named where Enter does that instead.
- **All apps** is at the foot of the panel, beside the hints. With nothing typed there is no panel: **Down** in the empty
  field opens it, as `autark-launcher --apps` does.
- **Words on the glass are the main ink**, quieter by size and weight, so that they read over any wallpaper.

## 5. Where we differ on purpose

- **Typed-trigger expansion is left out.** Wayland has no way to watch what is typed in another app without an input method.
- **Pasting needs `wtype`.** No Wayland protocol lets a launcher press keys in another window without a virtual keyboard, and
  adding one would add a crate; `wtype` is the usual tool and is used when found.
- **The file search is a walk, not an index.** It is fast enough under a few hundred thousand files and needs no daemon; very
  deep or very big folders are reached only in part, and hidden folders, `node_modules`, `target` and caches are not entered.
- **A small calculator only:** + - * / ^ and brackets (`x`, `×`, `÷` too), and `1,000` read as a thousand; the Calculator app
  is found by name for more.
- **The emoji table is ours**, with short English names; there is no skin tone or flag picker beyond a handful of flags.
- **Unchecked:** the paste itself with `wtype` (it is not installed here), and a snippet's `{clipboard}` on the live desktop.

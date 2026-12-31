# The file chooser for other apps

When an app asks the desktop for a file, to open or to save one, the dialog is Autark's: a Files window with only what
finding a file takes. Autark is the backend of [xdg-desktop-portal](https://flatpak.github.io/xdg-desktop-portal/)'s
file chooser, and of nothing else: screen sharing and screenshots stay with what Wayfire's configuration says.

```
app ──▶ xdg-desktop-portal ──org.freedesktop.impl.portal.FileChooser──▶ autark-files-picker ──▶ the dialog
```

## The parts

| File | What it does |
|---|---|
| `/usr/bin/autark-files-picker` | the backend and its dialogs (`crates/autark-files/src/picker/`) |
| `/usr/share/xdg-desktop-portal/portals/autark.portal` | tells the portal there is one |
| `~/.config/xdg-desktop-portal/wayfire-portals.conf` | picks it for `FileChooser` |
| `/usr/share/dbus-1/services/…desktop.autark.service`, `autark-files-picker.service` | start it when a dialog is asked for |

`./install.sh --root` (run the command it prints) and then `./install.sh` put them there. Log out and back in after.
With Wayfire's own `default=wlr;*` the portal uses Autark's chooser as soon as `autark.portal` is in `/usr/share`,
with or without the file in `~/.config`.

That file names no `default=`. xdg-desktop-portal 1.21.1 and later reads every `portals.conf` there is, and takes what
ours does not name from the next one: Wayfire's, with `default=wlr;*` and `Inhibit=none`. An older one reads ours
alone.

Nothing has to be enabled. The session bus starts the program, the frontend does so as it starts itself, and it leaves a
minute after the last dialog. It takes its name before it touches GTK, so the frontend never waits for a program that is
waiting for the frontend. It reads Files' settings and writes none of them: where a dialog was answered from and how its
view was set are kept in `~/.local/state/autark/picker.toml`.

## Which apps get it

Tried on 2026-12-30 behind xdg-desktop-portal 1.22.1, on the look harness's private desktop:

| App | Gets Autark's chooser | How that is known |
|---|---|---|
| GTK4 (4.22.4), `gtk::FileDialog` | yes, with nothing set | run: `tests/look/test_picker.sh` |
| GTK3 (3.24.43), `GtkFileChooserNative` | only with `GTK_USE_PORTAL=1`; without it, GTK3's own dialog | run by hand, both ways, open only |
| Qt | not tried: no Qt on this laptop | Qt 6.9's source: with `QT_QPA_PLATFORMTHEME=xdgdesktopportal`, or in Flatpak or Snap |
| Firefox 158 | yes, with its defaults (expected) | its source: `widget.use-xdg-desktop-portal.file-picker` is 2, which is yes for files |
| Discord | yes (expected) | Chromium's source (current, not Discord's copy): the portal when it offers version 3 or later |

A program that only has GTK3's `GtkFileChooserDialog`, or draws its own dialog, never asks the portal. Autark sets
neither variable: `GTK_USE_PORTAL=1 some-app` gives one GTK3 app the chooser.

## Layer surfaces pass no parent

A dialog is put over the app's window: the app names that window to the portal. A layer-shell surface has no such name.
GTK asks for one all the same, the compositor answers with a protocol error, and the program ends. So the Island's
dialogs (add to the shelf, the Downloads folder, export a pad) pass no parent, and whatever else Autark draws on a layer
must do the same.

The Island's card folds away while its dialog is open, so that all of the dialog shows, and comes back as it was when
the dialog closes: the selected files, an open pile and a pad's preview are still there. Asked for in between, with a
click on the notch or its shortcut, it shows; its pages have one dialog up at a time, so asking for another does
nothing.

## Checking it

```sh
cargo build -p autark-files --bins --example portal_app
cargo build -p autark-bar
sh tests/look/test_picker.sh
```

It uses a hidden desktop of its own, with a frontend that reads only a test folder (`XDG_DESKTOP_PORTAL_DIR`). On the
run of 2026-12-30 the frontend was up in under 0.2 s with the chooser started, and a dialog came in under 1 s.

After installing and logging in again, by hand. In each, the dialog should be the Files window with its sidebar:

1. **Firefox:** `Ctrl+O`, and saving a download with "Save file as". If GTK's dialog comes instead, set
   `widget.use-xdg-desktop-portal.file-picker` to 1 in `about:config`.
2. **Discord:** the **+** beside the message box, "Upload a File".
3. **The Island:** the Files page's **+**. The file picked lands on the shelf and the bar stays.

If a dialog does not come: `journalctl --user -u autark-files-picker -u xdg-desktop-portal -b`.

To go back to each app's own dialog, set `org.freedesktop.impl.portal.FileChooser=none` in
`~/.config/xdg-desktop-portal/wayfire-portals.conf` and log in again.

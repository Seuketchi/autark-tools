# The look harness

Screenshots of Autark's surfaces from a private headless desktop, to compare with a reference and measure. It is how
the Frost tickets (`docs/design/macos-look.md`) are checked.

```sh
cargo build                                   # the autark-* binaries, in target/debug (or set AUTARK_BIN)
tests/look/shoot.sh bar light                 # -> tests/look/out/bar-light.png, 1280x800, in about 3 s
LOOK=frost tests/look/shoot.sh desktop dark
tests/look/compare.sh bar                     # reference beside ours -> out/compare-bar-light.png
tests/look/compare.sh --ref frame.png --ours tests/look/out/bar-light.png   # a local picture beside ours
SIZE=1440x900 BLUR_INI=data/wayfire/blur.ini LOOK=frost tests/look/shoot.sh desktop light   # another size, Autark's blur rule
python3 tests/look/measure.py bar-height tests/look/out/bar-light.png --x 400 --expect 32   # Frost's bar; Linen's 31 is within the 2 px
python3 tests/look/measure.py corner-radius tests/look/out/notify-light.png 888 12 --border 1 --probe 24 --expect 16   # the card: its outer corner, 1 px border
python3 tests/look/measure.py contrast out/blur-off-light.png 100,0,400,31 --vs out/blur-light.png --expect-drop 0.8
```

`shoot.sh --help` lists the surfaces and variables. A shot is of the whole screen as the compositor shows it (blur
included), taken with `autark-shot screen`, so what you measure is what a user sees. Two runs of the same surface are
identical except for the bar's clock text.

- `settings.sh` is how Settings is shot and tested: **never `shoot.sh settings`**, whose private session bus leaves
  Settings talking to the real system bus, radios and files. See "Settings on a fake laptop" below.
- `files.sh` is how Files is shot, tested and timed: **never `shoot.sh files`** on a machine whose drives matter, for the
  same reason. See "Files on a fake laptop" below.
- `notes.sh` is how Notes is shot and tested: **never `shoot.sh notes`**, which leaves Notes on the real system bus. See
  "Notes on a fake laptop" below.
- `pim.sh` is how Mail and Contacts are shot and tested: **never `shoot.sh`** or a hand-started `autark-mail` or
  `autark-contacts`, which would reach real accounts. See "Mail and Contacts on a fake laptop" below.
- `widgets.sh` is how the desktop widgets are shot and measured: **never a hand-started `autark-notifyd`**, which reads the
  real batteries, notes, Manor and weather. See "Widgets on a fake laptop" below.
- `sandbox.sh` is the bubblewrap part `settings.sh`, `files.sh`, `notes.sh`, `pim.sh` and `widgets.sh` share; its head says what a script gives
  it.
- `session.sh` is the private desktop: its own session bus, `HOME` and short `XDG_RUNTIME_DIR`, and a headless Wayfire
  with `blur`, `session-lock` and `stipc`. Source it from any script that needs one. It unsets the real session's
  sockets, and `wf.py` refuses any runtime directory that isn't a harness one, so nothing here can send a key or a
  click to the desktop it is run from. Nothing outlives a session: `session_stop` ends every process that has the
  session's `XDG_RUNTIME_DIR`, which includes the services its bus started on its own (autark-ai, for one, which
  would otherwise sit on in the background for good, each holding inotify instances), and `shoot.sh` fails if one
  will not end. `sh tests/look/test_session.sh` checks that, with a tool, one that escapes its parent and one the bus
  starts.
- By default the private Wayfire is 1280x800 and blurs everything. `SIZE=WxH` gives it another size, and
  `BLUR_INI=<file>` puts that file's `[blur]` section in place of the harness's own: with `data/wayfire/blur.ini`, a shot
  is blurred the way the computer it is installed on blurs. `sh tests/look/test_harness.sh` checks both, and
  `compare.sh --ref`.
- `test_blur.sh [blur.ini]` checks what such a section blurs, on a striped wallpaper, against the same desktop with no
  blur: the bar, a bar panel, an app menu, an `org.autark.*` window and an overlay lose 80 % of the stripes' contrast,
  and another app's window and the overlays named as the Island and its outside-click catchers keep it. It needs foot,
  libgtk4-layer-shell and a `cargo build` of the wallpaper, the bar, Files and autark-shot.
- `wf.py` talks to that Wayfire: waits for a view, moves the pointer, clicks and types (`STEPS=` in `shoot.sh`).
- `measure.py` reads PNGs with the standard library only: pixels, a bar's height, a corner's radius, differences and
  contrast. `python3 tests/look/measure.py selftest` runs its tests (`test_measure.py`).
- `refs.txt` lists a public reference URL per surface. References are fetched into `~/.cache/autark-look/` and never
  committed: they are Apple's or Vorssaint's pictures. `compare.sh` refuses a cache inside the repository.
- The Island's pages are shot with variables of `shoot.sh`: `FAKES='mpris agents'` gives it something to show (any name
  it doesn't know runs `examples/fake_<name>`, and a word after a dash is that fake's argument),
  `ISLAND_PAGE=music` opens the card on a page through `org.autark.Island1.Open` on the private bus (`ISLAND_PAGE=grid`
  opens the module grid), `STEPS='type:mus'` types into whatever has the keyboard, and `PREP=<id>` runs
  `prep/<id>.sh` first, to put in the private `HOME` what a page reads. For example
  `NAME=island-grid FAKES='mpris agents' ISLAND_PAGE=grid tests/look/shoot.sh bar dark`.
- The auto theme is shot with mode `auto`: `NIGHT=0|1` is the flag `autark-nightlight` writes before anything starts, and a
  `night:0` / `night:1` step in `STEPS` flips it the way the daemon does (a rename over the file, then
  `examples/write_gtk_settings`, which writes the GTK settings and `gtk-4.0/gtk.css` as the daemon does), to see the look follow
  live. `WIDGETS=1` adds the desktop widgets on a private system bus, over an empty made-up `HOME`: none of your notes
  shows (for the widgets themselves use `widgets.sh`). For example
  `LOOK=frost NIGHT=0 NAME=auto-flip-night WIDGETS=1 STEPS='night:1;sleep:2' tests/look/shoot.sh desktop auto`
  (it needs `cargo build -p autark-common --example write_gtk_settings` too).
- `decor.sh [frost|linen] [light|dark]` is Autark's own Wayfire title bars (`plugins/autark-decor`, built with meson into
  `target/autark-decor`): foot, which asks Wayfire for a title bar, beside autark-calc, focused and not, with the pointer on
  close, and after theme.toml flips mode while it runs (`out/decor-<look>-<mode>-*.png`); then it drags, double-clicks,
  resizes from the grip and clicks each button, and fails if one does not do its job.
- `test_island.sh [light|dark]` checks the Island with Reduce motion on: a page opened, closed and opened again (by
  shortcut and by a click and Escape) leaves the bar and its shortcuts working, Downloads and Files cost no CPU while
  open, and a full-screen window stops the wave. It needs a release build of `autark-bar` and the `fake_mpris` and
  `fake_fullscreen` examples.
- `test_picker.sh` puts Autark's file chooser behind the real xdg-desktop-portal: the frontend of the session, told by
  `XDG_DESKTOP_PORTAL_DIR` to read a test folder, so the system's portal and your settings stay out of it. A plain
  GTK4 app opens, saves and cancels through it, the frontend's start is timed, and the Island's three file dialogs are
  asked for and answered, with the card folded out of each one's way, the bar still there after it, and the card back
  as it was. It needs
  `cargo build -p autark-files --bins --example portal_app`, `cargo build -p autark-bar` and `xdg-desktop-portal`.
- `dock-clicks.sh` clicks a dock icon 20 times with the pointer still while its window's title changes ten times a
  second, and counts the clicks that worked; then Enter after the dock's `focus` action, Keep in Dock and Quit. It needs
  `cargo build -p autark-dock --bins --examples`; `SHOT=file.png` also saves the icon's menu.
- `dock-login.sh` starts the dock with no window open, as a login does, on each side of the screen, and checks that the
  pinned apps show and take their room, and that a dock set to hide takes none and comes only for the pointer. It needs
  `cargo build -p autark-dock -p autark-shot`; `DOCK=` runs another build of the dock.
- `dock-minimise.sh` minimises and restores windows in slow motion and works out from a picture on the way where each one
  is going: its icon in the dock (shown, hidden or on the left), or the middle of the edge for a window on another
  monitor. A click on the icon has to bring the window back. It needs
  `cargo build -p autark-dock -p autark-shot` and foot; `DOCK=` runs another build of the dock.
- `test_layer_surfaces.sh` checks that the bar, the launcher, the switcher and the dock of a whole-workspace release build
  are layer surfaces: one crate's features can put libwayland-client before gtk4-layer-shell for all of them, and they
  then open as plain windows.
- `title-bars.sh <name> [light|dark] [decoration.ini]` shoots the title bar Wayfire draws for a window that asks for one
  (two foot windows), with Wayfire's defaults or with a `[decoration]` file such as `data/wayfire/decoration.ini`.
- `prep/` holds those scripts, one per page that needs files or settings (see `prep/README.md`).
- `out/` is ignored.

Checks pass within ±2 px and ±6 per colour channel unless the ticket says otherwise.

## Settings on a fake laptop

```sh
cargo build -p autark-settings -p autark-wallpaper -p autark-shot   # and: cargo build -p autark-settings --examples
LOOK=frost tests/look/settings.sh bluetooth bluetooth              # -> tests/look/out/bluetooth.png, 1920x1400
LOOK=frost tests/look/settings.sh bluetooth-dark bluetooth dark
LOOK=frost TALL=944 tests/look/settings.sh appearance-whole appearance   # a taller window, for a -whole frame
LOOK=frost STEPS='click:120,56;sleep:1;type:wifi' tests/look/settings.sh search appearance   # input first
tests/look/settings.sh test search_                                # the crate's tests that match, ignored ones too
tests/look/settings.sh selftest                                    # the sandbox holds what it says
```

A shot is the window alone at twice the size, as the design's PNGs are, over the wallpaper. Everything runs inside
bubblewrap: no network, a private session and system D-Bus on which nothing can be started by name (so no keyring
daemon), a fake `HOME`, a `/dev` with no device of the laptop's but the GPU's render node, `/sys` and `/etc` read-only
with fake trees laid over them, and an empty `/run` and `/var`. The script stops if the real system bus, any socket under
those four, `/run/user`, `/dev/rfkill`, a `/dev/hidraw*` or an input device shows inside. It does not hide the processor,
the memory, the GPU or the disks' sizes.

- `prep/settings-base.sh` makes the laptop: a user, a battery, two radios, and stub commands first on `PATH`
  (`sudo`, `pkexec`, `networkctl`, `systemctl`, `wpctl`, ...). `prep/settings-<pane>.sh`, when there is one, runs after
  it and adds what its page needs; a pane id's `-` is `_` in the name. The head of the base script says what a prep may
  write and how a fake folder replaces the real one or merges with it. A fake under `/run/user` stops the run.
- `examples/fake_settings_base.rs` serves a made-up BlueZ on the private system bus. A shot starts
  `fake_settings_<pane>` (when built) and then `base`; `FAKES=` names others. A new fake refuses to run elsewhere with
  `#[path = "fake_settings_base.rs"] mod base;` and `base::private_bus_only("fake_settings_<pane>")`.
- Each test runs in a process of its own with a fresh `HOME`, on the headless Wayfire.
- `SIZE`, `SCALE`, `SETTLE`, `KEEP` and the rest are in the head of the script. The design's frames use the green
  accent: `THEME_EXTRA='accent = "green"'`.
- While other work shares a target folder, hold one lock over the build and the shot, so that no other build replaces
  the binaries between them: `flock /tmp/autark-settings-build.lock sh -c 'cargo build ... && tests/look/settings.sh ...'`,
  with `CARGO_TARGET_DIR` or `AUTARK_BIN` saying where they are.

## Files on a fake laptop

```sh
cargo build -p autark-files -p autark-wallpaper -p autark-shot   # and: cargo build -p autark-files --examples
tests/look/files.sh before-home home light                       # -> tests/look/out/before-home.png, 2400x1424
tests/look/files.sh picker-save-dark picker-save dark            # the picker, 1840x1280
LOOK=linen tests/look/files.sh trash-linen trash
DISK=small tests/look/files.sh drive-full drive                  # a nearly full stick
DRIVE='mounted busy' tests/look/files.sh busy drive             # other modes of the disks service (here: won't eject)
tests/look/files.sh test window                                  # the crate's tests that match, ignored ones too
tests/look/files.sh bench                                        # files-bench.sh: window up, 20,000 listed, idle
tests/look/files.sh selftest                                     # the sandbox holds what it says
```

The sandbox is the one of Settings above, with the same checks and no real `/run/media`, `/media` or `/mnt`. Inside is
alex's made-up home with the Files design's "Low Tide" tree, its own Trash and recent files, dated from today
(`prep/files-design.sh`), and `examples/fake_udisks.rs` on the private system bus with a stick, "Field USB". HOME and
the stick are file systems of their own, so what is moved between them crosses disks and the stick can run out of room.
Each can only say how much is free, not how much of a bigger disk is taken: a usage meter reads nearly empty.

The states and variables are in the head of the script. Files is shot in Frost with the green accent, as the design is
drawn, though Linen is the default look. An Inbox file is old by its status change time too, which no script can set, so
a shot preloads a few lines of C that report the modification time for it; tests and the bench run without.

## Notes on a fake laptop

```sh
cargo build -p autark-notes -p autark-wallpaper -p autark-shot
tests/look/notes.sh before note-main light                    # -> tests/look/out/before.png, 2480x1520
tests/look/notes.sh home-dark home-main dark
LOOK=linen SIZE=960x760 tests/look/notes.sh half note-main    # half a 1920 px screen
VARIANT=disk-full STEPS='click:700,400;type:x;sleep:1.5' tests/look/notes.sh full home-main   # a save that fails
STEPS='sleep:0.5;outside:Garden/Kitchen garden.md;sleep:1.5' tests/look/notes.sh outside home-main
tests/look/notes.sh test ''                                   # all the crate's tests, ignored ones too
tests/look/notes.sh selftest                                  # the sandbox and every variant hold what they say
```

The sandbox is the one of Settings above. Inside is ada's made-up home with the Notes design's sample notes in `~/Notes`
(`prep/notes-design.sh`) and a Trash of its own; no folder of notes, Trash, mail or keyring of the real system's is
there. A state is a file in `notes-states/`, read as shell, that sets the window's size, the variant of the folder of
notes (no links, 412 notes, a missing folder, a full disk and so on) and the input; the head of `notes.sh` lists them.

Notes is shot in Frost with the green accent and `window_blur`, as the design is drawn. Its dates are the design's from
28 December to the year's end, and as many days back from today before that.

## Mail and Contacts on a fake laptop

```sh
cargo build -p autark-wallpaper -p autark-shot && cargo build -p autark-mail --examples
cargo build -p autark-contacts --bins --examples
tests/look/pim.sh before mail before light                     # -> tests/look/out/before.png, 2560x1560
tests/look/pim.sh before-contacts contacts before dark         # 2000x1400
MAIL_STATE=offline tests/look/pim.sh offline mail before       # another of fake_mail's situations
tests/look/mail-fixture.sh dark                                # the Mail 'before' shot, as out/app-dark.png
tests/look/pim.sh test mail ''                                 # all the crate's tests, ignored ones too
tests/look/pim.sh selftest                                     # the sandbox holds what it says
```

Mail is `examples/fake_mail`, the app's windows over two made-up accounts (alex@example.org, alex@example.net) and two
unsent drafts (`prep/mail-drafts.sh`). Contacts is the real app, with `examples/fake_carddav` as its accounts service
and address book on the private bus. There is no network, nothing is started by name on either bus, and the real HOME,
keyring, mail and contacts are not inside.

A shot's state is a file `pim-states/<app>-<name>.sh`: `MAIL_STATE` or `CONTACTS_STATE`, `STEPS`, `SIZE`,
`AUTARK_PIM_NOW` and `DRAFTS=none`, as the head of `pim.sh` says. A shot of the writing window clicks it open and then
says `window:New message`:

```sh
STEPS='click:580,25;window:New message;type:hello' tests/look/pim.sh write mail before   # 1360x1368
```

## Widgets on a fake laptop

```sh
cargo build -p autark-notifyd -p autark-wallpaper -p autark-shot -p autark-bar -p autark-dock
cargo build -p autark-notifyd --examples && cargo build -p autark-bar --example fake_stats
tests/look/widgets.sh desktop                  # -> tests/look/out/desktop.png, 3840x2160 (1920x1080 at 2)
MODE=dark BATTERY=low MANOR=offline tests/look/widgets.sh desktop
WINDOWS='300 200 900 600' tests/look/widgets.sh desktop        # a real window over some of the widgets
tests/look/widgets.sh selftest                 # the sandbox, the stand-ins and the clock hold what they say
tests/power/widgets.sh                         # nothing happens while they are covered or the screen is locked
```

The sandbox is the one of Settings above. Inside is ada's made-up home with a pinned note, a location and a made-up
weather reply (`prep/widgets.sh`), and stand-ins on the private buses for UPower, logind (`LockedHint`), autark-manor
(fed by `autark-manor/tests/fixtures`) and autark-stats. The clock stands at `AUTARK_WIDGETS_NOW` (the design's Monday
28 December 2026, 16:20 at +08:00), so two shots of one state are the same picture. A state is a file in
`widgets-states/`, read as shell; the head of `widgets.sh` lists what it can set, and the same name in capitals sets it
from outside.

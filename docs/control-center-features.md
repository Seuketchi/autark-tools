# The Control Center: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Control Center panel that drops from an icon in its menu
bar. The owner wants ours to match it where it makes sense. This file is the list, written from the owner's reference picture
(`notes/refs/control-center.png`): **nothing here is its code, its wording or its assets**.

## 1. What the reference panel is

- **Tiles:** Wi-Fi, Bluetooth and AirDrop as rows of a block, Focus (Do Not Disturb) and Dark Mode as tiles beside it.
- **Two sliders:** Display (brightness) and Sound (volume).
- **A now-playing strip:** the cover, the track, the artist, and pause and next.

## 2. What we build, and where it lives

| Piece | Where |
|---|---|
| The icon (two sliders) in the bar, which also holds Wi-Fi and sound (the bar has no icons of its own for them), and the panel it opens | `crates/autark-bar/src/control/mod.rs`, hooked in `main.rs` |
| What each tile says, `theme.toml`'s edit, the slider mapping | `control/state.rs` (no widgets, tested) |
| Wi-Fi | the bar's own `wifi::Source` (iwd, else NetworkManager); a click turns the radio on or off, and the row "Wi-Fi networks" under the tiles opens a page with the switch and the networks to join (`wifi::panel`) |
| Bluetooth | `control/bluetooth.rs`: BlueZ on the system bus; a click powers the adapter |
| Do Not Disturb | `control/focus.rs`: autark-notifyd's `Focus` property and `SetFocus` |
| Dark mode | the theme (`theme::look()`); a click writes the other of `light` and `dark` into the user's `theme.toml` |
| Display | `autark_common::backlight` for the level, logind's `Session.SetBrightness` to set it |
| Sound | the bar's PipeWire source (`volume::source()`): the default output's level, and mute on its icon; the arrow at the slider opens a page to choose the output (`volume::outputs`) |
| The strip | `mpris::hub()`: title, artist, cover (a local file), play/pause, next |
| Look | `control/control.css`, installed after `bar.css`: rounded; black with white on it in Linen, the menu glass (`@glass_menu`) with `@text` in Frost |

## 3. Interactions

- **Click the icon** to open the panel, and again (or elsewhere) to close it.
- **A tile** is lit while its thing is on. Wi-Fi names the network, Bluetooth names the device connected (or counts several),
  Do Not Disturb and Dark mode say On or Off, and Dark mode says Auto while the theme follows the night.
- **A tile that has nothing behind it is left out**: no Wi-Fi device, no Bluetooth adapter. The ones left fill the grid.
- **The sliders** send the latest value of a drag every 60 ms. Display is left out on a machine with no backlight (a desktop),
  Sound without an output, and the strip while no player runs.
- **Free when idle.** A closed panel has no timer, no signal match and no read. Opening it reads the backlight and Focus once
  and starts watching BlueZ; closing stops that. The cover is read only while the panel is open.

## 4. Where we differ on purpose

- **Our own look**: rounded tiles and the accent for a lit badge, with no Apple glyphs, fonts or artwork. In Linen it is in
  the Island's style, a pure-black card with white text and glyphs in light and dark alike. In Frost it is glass like the
  bar's other surfaces, light or dark with the desktop, and every word on it is the main ink: it is nearly solid until
  `window_blur` says the compositor blurs popups.
- **No AirDrop**, and no row for it: there is nothing behind it on this desktop.
- **Do Not Disturb** is the notification daemon's Focus, so it also holds back banners that are not critical.
- **Dark mode writes the file** that Settings writes (`theme.toml`'s `theme` key, other keys and comments kept), and the
  desktop follows it live. From Auto, a click sets an explicit light or dark.
- **Left out:** a Focus with kinds or schedules, a screen-time or keyboard-light slider, each app's own level and picking the
  player (the Volume mixer and Music pages of the Island do that), and seeking in the strip.
- **Unchecked:** the Bluetooth and Wi-Fi switches were not clicked on the real radios, and a click on the Display slider was
  not made against the real backlight (logind's call is the one `autark-brightness` already makes).

# The Island's Controls page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a home page in its notch-style island, which the owner
calls Controls. The owner wants ours to match it feature for feature. This file is the list, written from the owner's
description of it (the plan in `island-modules-plan.md`, section 1.1): **nothing here is its code, its wording or its
assets**; the Rust is written from this list.

## 1. What the reference page is

The page of the open card that is shown first: a few **levels**, a **card for the music**, and a **rail of round tiles**.

- **Levels.** Volume (a mute button, a slider and a menu of the output devices, with a link to the volume mixer),
  brightness (with a chooser for the display when there is more than one) and the keyboard's light. They sit in the top row
  when there is room and in a row below it otherwise.
- **The music card.** The cover, the title and artist and a small transport. Clicking the card opens Now Playing; with
  nothing playing it starts the preferred player.
- **The rail.** Round glyphs over a name: keep awake, mic mute, screenshot, screen recording, speed test, mixer,
  scratchpad, timer (with a live count while one runs) and calendar (with the next event). A tile that is on is tinted:
  keep awake yellow, the mic muted or a recording red, the timer orange.
- **Settings.** The tiles can be reordered and hidden; several are hidden at first.
- **Closed island.** Level notices (an icon and a bar) when volume, brightness or the mic change; a notice is held back
  while the open page already shows that level.

## 2. Where each piece of data comes from

| Piece | Source | When it is read |
|---|---|---|
| Output volume, mute, the outputs and the default one, the default mic's mute | PipeWire, through `autark_common::audio::spawn` (events, no polling) | Watched from the first time the page is shown; the page redraws only while it is shown |
| Changing them | `wpctl set-volume`, `set-mute`, `set-default` (`audio::set_volume`, `toggle_mute`, `set_default`), and `wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle` for the mic | On the click, from the main loop |
| Screen brightness | `/sys/class/backlight/*` (`autark_common::backlight`); set through logind's `Session.SetBrightness`, as `autark-brightness` does | When the page opens and after a change of its own (sysfs sends no event when another program changes it) |
| Keyboard light | `/sys/class/leds/*kbd_backlight`; set through the same logind call | The same |
| The music card | `crate::mpris::hub()` (the same hub Now Playing uses) | On its events |
| Keep awake | The Island's own hold (`autark-keep-awake`), through `PageEvent::KeepAwake`; the state comes back through `ModulePage::keep_awake_changed` | On the change |
| Night light | `org.autark.NightLight1` (`Toggle`, property `Active`) | When the page opens; flipped locally after a toggle |
| Screenshot, record | `autark-shot screen`, `autark-shot record`, started after the card has hidden | On the click |

## 3. Interactions

- The volume slider sets the default output's level (at most every 60 ms while it is dragged); the speaker button mutes it.
  The output's name opens a list of the outputs: a click makes one the default, and the last line opens the mixer page.
  Escape closes the list first.
- Brightness and the keyboard light are sliders. A screen is never taken below 5 % (it looks off). With more than one
  backlight a button names the display and steps to the next.
- The music card opens Now Playing; its three buttons go to the player through the hub.
- A tile acts when clicked. Tiles that open a page ask the Island to show it (`PageEvent::Show`); one whose page is not
  there says so in the strip. Screenshot and record close the Island first and run after it has hidden.
- Keys: arrows move over the tiles, Return chooses, 1 to 9 choose a tile by place.
- The order and the hidden tiles are in `island-controls.toml`:

  ```toml
  order = ["keep-awake", "mic", "screenshot"]   # these first, in this order; the others follow in the default order
  hidden = ["mixer", "scratchpad", "timer"]   # absent: these three
  ```

## 4. What we already have, and what we reuse

`autark_common::audio`, `autark_common::backlight`, the keep-awake hold of the Island (`quick.rs`), `crate::mpris`, NightLight1,
`autark-shot` and the shared rail of `pages/tiles.rs` (which Tools uses as well).

## 5. Where we differ on purpose

- **No cover** on the music card: the cover is loaded by the Now Playing page, and the card opens that page on a click.
  With nothing playing the card says so and does nothing; starting a preferred player is Now Playing's own work.
- **No speed test tile** (it needs the network, which the Island does not use).
- **No calendar tile**: Autark has no calendar of its own; the owner's calendar is in Google, kept by Alfred.
- **The mixer, scratchpad and timer tiles are hidden at first**, because the mixer has its link beside the volume
  and the other two open pages that are built later. They come back from the file.
- **No in-page settings view** for the tiles: the order and hidden set are edited in the file (Tools has an edit mode).
- **No level notices in the closed Island** from this page; they belong to the OSD (`autark-osd`), which already shows them.
- **A second PipeWire watcher** is started the first time Controls or Tools is shown (the bar's own belongs to the bar's
  widgets); it wakes only when PipeWire reports a change.

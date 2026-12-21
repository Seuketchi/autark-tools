# The Island's Volume mixer page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a volume mixer page in its notch-style island. The owner
wants ours to match it feature for feature. This file is the list, written from the owner's description of it (the plan in
`island-modules-plan.md`, section 1.2): **nothing here is its code, its wording or its assets**.

## 1. What the reference page is

- **A desk of vertical faders.** The master output, then the microphone (when it has a level), a divider, and one column per
  app in a rail that scrolls sideways. A column has the app's icon with a "playing" dot, a fader from 0 to 200 % that turns
  warm above 100 %, a percentage that can be clicked to type a value, a reset to 100 % and a mute.
- **A menu for each app.** Pin it to the front, move it left or right, choose its output device, reset it, hide it. A
  command-drag reorders the columns.
- **A top row.** The output-device menu, and a toggle that swaps the desk for an options list: the system output, the
  sound-effects output and the microphone pickers, a microphone level, hide inactive apps, lower the volume when headphones
  are unplugged, manage the hidden apps.
- **Data.** Per-app audio taps, event-driven, with no polling.

## 2. Where each piece of data comes from

| Piece | Source |
|---|---|
| The outputs, the default output and its level and mute; the inputs, the default input and its level; the apps' streams, each with its level and mute | PipeWire through `autark_common::audio::spawn`, shared with the Controls and Tools pages (`tiles::audio`): events only, watched from the first time one of those pages is shown |
| Changing a level or a mute | `wpctl set-volume <id> <level>` and `set-mute <id> toggle` (`audio::set_volume`, `toggle_mute`): `wpctl` takes more than 1.0, so a fader can go to 200 % |
| The default output and input | `wpctl set-default` (`audio::set_default`) |
| An app's output | `pw-metadata <stream id> target.object <node name>`, and `pw-metadata -d <stream id> target.object` for the default |
| Pins, order, hidden apps | `$XDG_STATE_HOME/autark/island-mixer.toml`, by app name |

## 3. Interactions

- The fader sets the level of what its column stands for, at most every 60 ms while it is dragged. The level is on the scale
  `wpctl` shows (100 % is 1.0). Above 100 % the fader's bar turns amber. A tick marks 100 %.
- The percentage under a fader is a button: a click turns it into a field. Return sets the value (kept between 0 and 200),
  Escape or leaving the field puts the number back.
- The speaker button mutes; a muted column is drawn quieter.
- "…" under an app opens its actions under the desk: **Pin** (a pinned app stays in front of the others), the two arrows
  (one place left or right, inside its group: a pinned app does not pass an unpinned one), **Reset** (100 %), **Hide**, and
  **Play through**, a list of the outputs with "Default output" first.
- **Options** (a button in the top row) swaps the desk for the default output and the default input (a click makes one the
  default), the microphone's level, **Hide apps that are not playing**, and the hidden apps, each with a button to bring it
  back. **Desk** or Escape goes back.
- Escape closes, in turn, a percentage being typed, the actions of an app, the options.

The state file:

```toml
pinned = ["Firefox"]
hidden = ["Chat"]
order = ["Spotify", "Firefox"]
hide_inactive = false
```

## 4. What we already have, and what we reuse

`autark_common::audio` (the PipeWire watcher, `wpctl`; `Stream.running` is the one addition for this page), `tiles::audio`
and `tiles::Throttle` from the Controls page.

## 5. Where we differ on purpose

- **The playing dot and "hide inactive apps" come from one new field.** `autark_common::audio::Stream` gained `running: bool`
  (additive, false until PipeWire says), taken from the stream node's state (`Running`, as against idle or paused); the
  node's info listener now also reads the state bit. The dot is lit on a running stream; with "Hide apps that are not
  playing" on, the columns of streams that are not running are left out. The setting is kept in the state file.
- **A column for each stream, not for each app.** An app with two streams has two columns, told apart by their titles in
  the tooltip; they share their pin, their place and their hidden state, which are by app name.
- **The actions are inline under the desk, not a pop-up**, as the Controls page does its list of outputs; a pop-up in a layer
  surface takes the keyboard in ways the Island does not otherwise need.
- **No drag to reorder the columns**; the two arrows move an app.
- **The choice of an output for an app is not kept** (the stream's id is not the same next time); the reference keeps it.
- **Left out of the options**, because nothing here backs them: the separate sound-effects output (`autark-osd` and the shot
  program play theirs on the default output), and lowering the volume when headphones are unplugged (the bar's output rules
  in `sound.toml` choose the output when one comes or goes).

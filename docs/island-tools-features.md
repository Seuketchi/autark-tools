# The Island's Tools page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a quick launcher of tools in its notch-style island.
The owner wants ours to match it where it makes sense on Linux. This file is the list, written from the owner's description
of it (the plan in `island-modules-plan.md`, section 1.8): **nothing here is its code, its wording or its assets**.

## 1. What the reference page is

A **rail of tool tiles**, each an icon over a title with an "active" dot. In order: keep awake, cleaner, quick toggles, mic
mute, screen OCR, colour picker, clipboard, window layout, cleaning mode, packages, media tools, URL cleaner, uninstaller,
screenshot, recorder, camera preview and scratchpad.

- **What a tile does.** Some act at once (keep awake, the mic). Some hide the Island first and then act (screenshot, OCR, the
  picker). Some open inside the page, and a back button returns to the rail.
- **An edit mode.** A grid of five columns; a tile is dragged to reorder; a minus badge hides it; a tray lists the hidden ones.
- **Keys.** Arrows, Return, 1 to 9, and Escape in layers.

## 2. Where each piece of data comes from

| Tool | What it runs | Notes |
|---|---|---|
| Keep awake | The Island's hold, through `PageEvent::KeepAwake` | Dot while a hold runs; left off when `autark-keep-awake` is not installed |
| Mic mute | `wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle` | Dot while the default mic is muted (PipeWire events) |
| Text | `autark-shot text` | After the Island hides |
| Colour | `autark-shot pick` | After the Island hides |
| Clipboard | `autark-launcher --clipboard` | After the Island hides |
| Screenshot | `autark-shot screen` | After the Island hides |
| Record | `autark-shot record` | After the Island hides |
| Camera | Opens the Camera mirror page | `PageEvent::Show("camera")` |
| Scratchpad | Opens the Scratchpad page | `PageEvent::Show("scratchpad")` |

## 3. Interactions

- A click on a tile runs it. The Island hides first by itself (`PageEvent::Close`) and the program starts 450 ms later, one
  one-shot from the click, so the card is out of the picture.
- **Edit** (a button in the top row) turns on the edit mode: the tiles show a minus badge and can be dragged onto one another
  (the dragged tile goes in front of the one it lands on); the hidden tiles are in a tray below with a plus badge. **Done**
  or Escape leaves it. Every change is written to `island-tools.toml` at once:

  ```toml
  order = ["mic", "keep-awake", "text"]   # these first; the others follow in the default order
  hidden = ["camera"]                      # absent: none
  ```
- Keys: arrows move over the tiles, Return runs the one the arrows are on, 1 to 9 run a tile by place. Escape leaves the edit
  mode, then closes the Island.

## 4. What we already have, and what we reuse

`autark-shot` (screen, record, text, pick), `autark-launcher --clipboard`, the Island's keep-awake hold, `autark_common::audio`
for the mic, `autark_common::launch::run_later`, and the shared rail of `pages/tiles.rs`.

## 5. Where we differ on purpose

Left out, because they only make sense on macOS or have no program here: **cleaner, quick toggles, window layout, cleaning
mode, packages, media tools, URL cleaner and uninstaller**. (The owner decided that no tile for `autark-pkg` is made for now.)
Tiles are the 5 columns of the reference; the drag is the stock GTK drag (not checked on this machine's headless harness, which
cannot drag); the minus and plus badges also work with a click.

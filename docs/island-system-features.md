# The Island's System page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a System page in its notch-style island. The owner
wants ours to match it feature for feature. This file is the list, written in our own words after reading what the page
shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **A grid of cards:** CPU %, GPU %, memory %, battery, network down and up, free disk, system power in watts, fan RPM
  and connected devices. Each card has a big figure and a meter, which turns warm at 85 %, at low battery and at low
  disk.
- **Clicking a card** opens a detail with a big value, a history graph and rows (temperatures, swap, purgeable space,
  battery health, top processes, a speed test).
- **Data:** a sampler at 2 s that runs only while this page or a detail is open.

## 2. Data sources

`autark-stats` serves `org.autark.Stats1` at `/org/autark/Stats1`. The page uses:

| Member | Use |
|---|---|
| `Watch(u interval_ms)` | Called with 2000 when the page becomes the one shown. The service samples only while somebody watches. |
| `Unwatch()` | Called when the page stops being the one shown (the Island closed, another page picked). |
| `Snapshot() -> s` | One reading as JSON, asked for when the page opens so the cards fill at once. |
| `Updated(s)` signal | A reading every interval while watched: CPU, memory, disk and network rates, power, battery and the apps with their processes. |

Free disk is not in the snapshot. The page reads the home folder's filesystem (`filesystem::size`, `filesystem::free`
through GIO) once per update, off nothing else.

The page holds no proxy, no signal match and no timer while it is not the one shown, and `Unwatch` is sent when it goes
inactive. If `autark-stats` leaves the bus the page says so; when it comes back the page asks again.

## 3. Interactions

- **Cards:** CPU, memory, free disk, network (down and up), battery and power, two across. A card with nothing to show
  (no battery, no power reading) is left out. The meter is the reading as a share of its whole; it turns amber at
  85 % (CPU, memory), at 20 % battery left (not while charging) and at 10 % disk free.
- **Click a card:** the detail shows the big figure, a graph of the readings taken while it has been open (the newest
  120), rows (cores, swap, read and write rates, battery health and cycles, power source), and the five busiest apps by
  CPU, memory or watts, as the card is.
- **Back:** the button in the detail, Backspace or Escape closes the detail first; a second Escape closes the Island.
- **Activity:** the button in the top row runs `autark-monitor` and closes the Island.

## 4. What we reuse

`autark-stats`' snapshot type (`autark_common::stats::Snapshot`), the Island's card, caption and button styles.

## 5. Where we differ on purpose

- **No speed test.** It needs the network, and these tools are local and free of it.
- **No GPU, temperature, fan or connected-device cards or rows, and no purgeable space.** The snapshot does not carry
  them, and the page shows only what it is given; they appear when the snapshot gains them.
- **Power comes from the snapshot** (`power`, and `battery.watts`), which is what `StatsPower1` feeds; the page does not
  call it itself.
- **Free disk is read by the page**, once per update, from the home folder's filesystem.
- **The history starts when the page opens** and is dropped when it closes: nothing is kept between visits.

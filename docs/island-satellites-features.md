# The Island's satellites: what the reference does, and what we build

Vorssaint's island floats round buttons beside and below its card (`refs/vorssaint-now-playing-wide.png`). The owner wants
five of them in the same places. Nothing here is its code, wording or assets.

| Place | Satellite | What it does |
|---|---|---|
| left, top | All modules | opens the module grid |
| left, under it | Timer | opens the Timer page |
| right, top | Settings | closes the Island and starts `autark-settings island` |
| right, under it | Volume mixer | opens the Mixer page |
| below the card | Now Playing | opens the Now Playing page |

The order is `quick::buttons()`; `stage::slots` fills left, right, left, right and then below.

## Where we differ on purpose

- **Keep awake and Notifications have no satellite.** Keep awake is the tile on the Controls and Tools pages: a click opens a
  menu of lengths (30 min, 1 h, 2 h, 4 h) under the card, and a click while a hold runs ends it. The notification centre is
  the Notifications page of the grid. (Before this the Tools tile started an hour at once; it now asks for the length.)
- The grid button is the satellite only: the card's top row does not repeat it.

## The card's top row and the screen

- With nothing live, the open card has no head (the signs and one line) over its top row.
- There is one Island, on the screen Wayfire has focused: it moves when another screen gains focus, also after one is
  unplugged and plugged in again, and not while the card is open (`island/screen.rs`; needs the `ipc` and `ipc-rules`
  plugins).

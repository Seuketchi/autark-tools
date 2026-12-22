# The Island's Manor page

What the home wall shows, at a glance, in the Island (design D; `design/manor-widgets.md`). Read-only. Super+Alt+H, the
grid's Manor tile, or `org.autark.Island1.Open 'manor'`.

The Super+Alt+H binding belongs to the desktop's `wayfire.ini`, which is in the Autark repository, not here.

## 1. When it is there

Only with a manor account (Settings, Accounts). Without one there is no tile and no page; `Open` says "Manor is not
available". Adding or removing the account shows or hides it at once.

## 2. Data

`org.autark.Manor1` (`crates/autark-manor`): `Snapshot` once and the `Changed` signal, for as long as the bar runs.
Asking for a snapshot asks the wall nothing. `Watch` while the page is shown and `Unwatch` when it is not, so the wall is
read only while somebody looks. The bar therefore starts the service when it starts.

A service that dies, or does not answer `Snapshot` or `Watch`, is asked again after 30 seconds, then less and less often,
up to every 15 minutes. A hidden page keeps what `Changed` says and draws it when it is next shown.

## 3. Tiles

The page is 512 x 388 inside the 540 px card: 304 + 200, then four of 122, then 304 + 200, 8 apart.

| Tile | Shows | With nothing to show |
| --- | --- | --- |
| Coming up | countdown, start time and title, the next two events, today's line from this hour | Nothing coming up |
| Fridge power | watts of the plug the fridge is on, the peak, a bar an hour | No reading yet |
| Chores | a ring with the number left | No chores today |
| Groceries | how many to buy, and which | Nothing to buy |
| Fridge | the wall has no use-by dates yet | No dates yet |
| Tonight | dinner and its day | No meal planned |
| Alfred asks | not connected yet | |
| Money | not connected yet | |

- A part the wall did not send says "No data" (power: "No reading yet"), never zero.
- Events that are over are dropped. An event with no end is drawn an hour long.
- The meal's ready and start times are not in the summary, so the tile leaves them out.
- Old figures (the wall says so, or the last read is over five minutes old) say "as of 14:05" and stay at full strength.
- The plug reports on its own schedule: a reading over five minutes old says its own "as of" on the Fridge power tile,
  also when the wall's answer is fresh. That tile's "as of" stands before the peak, not beside the name.
- Times read 12- or 24-hour as Settings > Date & Time says. On the 12-hour clock the big time is 40 px, not 48,
  with a small AM or PM, and does not grow with the text size, so that the later events fit at 130% text.
- Offline, refused, locked or unreadable: the wall's tiles go grey and say so. No old data is shown.

## 4. Money and Alfred's questions

The wall's summary carries neither, so both tiles say "Not connected yet". `private()` in `pages/manor.rs` is the one
place to fill them in from a future source. The page already draws them:

- **Money** is masked (six dots, empty bar) every time the page is shown. A click shows the figure, the bar and "left of
  2,000.00"; a second click or leaving the page masks it. A screen reader hears "Money, hidden" while it is masked.
- **Alfred asks** lists up to three questions and the total, with no buttons. Solid while live, neutral when old.

The closed Island's count of questions is off and not built.

## 5. Look

Figtree, on this page only. The small lines and labels are 12 px, not the design's 11. Event times are in the wall's warm
time colour. The Island is black in light mode too, so each look uses its dark colours. Text reads at
4.5:1 or better (a test reads `manor.css`). No animation and no timer: the countdown moves on each time the wall is read,
once a minute. The charts are decoration; each tile's name, which a screen reader speaks, carries the figures.

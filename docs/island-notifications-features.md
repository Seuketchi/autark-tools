# The Island's Notifications page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Notifications page in its notch-style island. The
owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what the
page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **A grid of message cards:** app icon and name, time, Open, and dismiss. Each card has a title, a subtitle and the
  body. The top row has clear all (it asks first).
- **The inbox** is in memory, holds the newest 50 and lasts this session only. Dismiss and clear touch only this inbox.
- **Mirroring:** banners are read from the system notification UI, and the Island can show them in itself and hide the
  system's own banner.
- **Closed Island:** a 3 s banner for each new notification. Holding the pointer on it shows a larger preview.

## 2. Data sources

`autark-notifyd` is the notification service and keeps what is not transient in its centre (newest first). The page
reads that over `org.autark.Notifications1` at `/org/autark/Notifications`. These are new, and the old `Kept` call, which
the lock screen reads, is as it was:

| Member | What it does |
|---|---|
| `KeptItems() -> a(ussssx)` | The kept notifications, newest first: id, app name, icon (a name or a path), summary, body and when it came (Unix seconds). |
| `Dismiss(u id)` | Dismisses one, as its × does. An id that is not kept is ignored. |
| `Clear()` | Dismisses every kept notification, as the centre's Clear all does. |
| `Open(u id)` | Opens it as clicking its card does: its `default` action is invoked (the sender hears `ActionInvoked`), or the page of its `x-autark-open` hint opens, then it is dismissed. With neither, it is just dismissed. |
| `KeptChanged()` signal | Already there: call `KeptItems` again. |

An id is the one the sender was given by `Notify` (a replacement keeps it), and a new one is never one handed out
before, so an id stays one notification for as long as it is kept, whatever is dismissed around it. Dismissing through
the page is the same as through the centre: the sender is told with `NotificationClosed` (reason 2).

The page lists the notifications when it opens and again at each `KeptChanged` (and when the daemon appears on the bus).
When the page is not the one shown it holds no proxy, no signal match and no timer. It has no timer at all.

## 3. Interactions

- **A card:** the app's icon (a path, or one the theme has, else a tile with the app's first letter), its name, how long
  ago, the title and the body (markup when the body is valid markup, three lines at most).
- **Open** (the card's first button): opens the notification (see above) and closes the Island.
- **Dismiss** (the second): dismisses it; the list follows the signal.
- **Clear all** (the top row): asks inside the page ("Clear all 3 notifications?"), then clears. Escape cancels the
  question, then closes the Island.
- With nothing kept the page says "No notifications"; with the daemon off the bus it says the notification centre is not
  running, and lists again when the daemon starts.

## 4. What we reuse

`autark-notifyd`'s kept list and its card's rules (the default action, `x-autark-open`, markup that must parse), the
Island's card, button and caption styles, and the Clipboard page's relative time.

## 5. Where we differ on purpose

- **No mirroring into the closed Island** (owner decision 4). `autark-notifyd` already draws its own banners, so mirroring
  them would show each one twice. Nothing is shown in the closed Island for a notification.
- **One column, not a grid.** The card is 360 px wide on this page, which fits one card across.
- **No cap of 50 and no "this session only" here:** the page shows what notifyd keeps, which is notifyd's own list (in
  memory, newest first).
- **No subtitle:** the Freedesktop notification has a summary and a body only.

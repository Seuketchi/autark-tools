# The Island's Calendar page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Calendar page in its notch-style island. The
owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what the
page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **Wide layout:** a month grid on the left and an agenda on the right. **Narrow layout:** a strip of 7 days over an
  agenda, with a toggle for the month grid.
- **Days:** today and the selected day are circled, and up to 3 colour dots show that day's calendars.
- **Agenda:** grouped by day. Each event card has its calendar's colour bar and tint, a "now" or "next" tag, the title,
  the time range or "all day", the calendar and the place. Clicking a card opens the event in the calendar app.
- **Top row:** month and year; previous, Today and next (by week over the strip, by month over a grid).
- **Countdown:** right-clicking a future event marks it for a countdown. Settings has a countdown to the next event with a
  lead time, time left in the current event, week numbers and a per-calendar filter.
- **Data:** the system calendar store; refreshed on change and by one-shot timers at the next event edge.
- **Closed Island:** a countdown before an event starts and during its last hour.

## 2. Data sources

`autark-calendar` already keeps every signed-in account's events (CalDAV) and serves `org.autark.Calendar1` while its
window is open. For the page it gained a mode with no window:

- `autark-calendar --service` serves `org.autark.Calendar1` and nothing else (no GTK, no display) and leaves after 120 s
  with no call. `crates/autark-calendar/data/org.autark.Calendar1.service` is the session D-Bus activation file for it
  (`install.sh` installs it with the other `data/*.service` files that have a `[D-BUS Service]` section), so the first
  call from the page, Kith or a script starts it.
- `Agenda(from, days)` (as before) now also gives each event its `color` and the `day` it is listed under, so a caller
  can group by day and colour a bar without a second call. `Calendars()` is as it was.
- New signals: `EventsChanged()` (an event was added or deleted through the service) and `CalendarsChanged()` (a fresh
  read found a different set of calendars). They carry nothing; the listener asks again.

**The bar does no network and starts no sync of its own** (owner decision 3). It asks the service, and the service does
what the Calendar app already does with the accounts the owner signed in. The bar keeps nothing on disk.

The page asks for the grid's 42 days when it opens, when the month changes, and at each signal. With the page closed it
holds no proxy, no signal match and no timer.

## 3. Interactions

- **Month grid** (left, six weeks, the week starting as `calendar.toml`'s `week_start` says): today is ringed, the
  selected day is filled, the days of other months are dim, and each day has up to three dots, one per calendar.
- **Agenda** (right): from the selected day on, grouped under "Today", "Tomorrow" or the day's date. Each card has its
  calendar's colour bar, the title, "Now" (while it runs) or "Next" (the first timed event to come), the time ("09:30 –
  10:00", "All day", "from 22:00", "until 01:00"), and the place (else the calendar). With nothing planned it says so.
- **Top row:** the month and year, previous and next month, Today. The arrow keys move the selected day by one or seven
  days, Page Up and Page Down the month.
- **A click on an event** opens `autark-calendar` and closes the Island. The app takes no day argument yet, so it opens
  as it is.
- **Without the service** (no accounts, or no answer) the page says "The calendar is not available" and still shows the
  month.
- **Countdown** (`island-calendar.toml`, `countdown_minutes`, **off at 0, the default**): in the closed Island the page
  says "Title · 10:30" for the event that starts within that many minutes, and "Title · ends 11:00" in the last hour of
  one that runs. The text is fixed, so nothing ticks. One one-shot timer waits for the next edge (the lead time before a
  start, the start, an hour before the end, the end), and at midnight the day is read again; it is armed only with the
  countdown on. With it on, the page reads today and tomorrow once when the bar starts (the service does the network).

## 4. What we reuse

`autark-calendar`'s backend and the `Agenda` and `Calendars` calls, its `calendar.toml` week start, the Island's card,
button and caption styles, `autark_common::launch` to open the app.

## 5. Where we differ on purpose

- **Wide layout only.** The card is 540 px wide on every page, so there is no 7-day strip and no month toggle.
- **No system calendar store.** Events come from `autark-calendar` (CalDAV), through the service.
- **No colour tint on the cards**, only the colour bar.
- **No "mark an event for a countdown" with a right click, no week numbers and no per-calendar filter.** The countdown
  is for whatever starts next, with its lead time in `island-calendar.toml`.
- **No "time left" ticking**; the sign says when the event ends.
- **A click opens the app, not the event:** `autark-calendar` has no argument for a day or an event.
- **No permission card:** access is the accounts the owner signed in with `autark-accounts`.

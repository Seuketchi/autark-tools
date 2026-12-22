# The Island's Clipboard page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Clipboard page in its notch-style island. The
owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what the
page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

A list of **history cards**, comfortable or compact (a setting). A card shows a text (with a colour swatch when the text
is a colour), an image thumbnail or files, the time, a Command+1–9 hint and buttons for copy, pin, delete and edit image.
It also shows the source app. A compact card opens in place when the pointer rests on it.

- A click pastes into the app that had the focus (it only copies, when it has no permission to paste). Up and down
  move the highlight, Return pastes, Command+1–9 pastes the n-th card.
- Typing reveals a search field, and the matches are shown in bold.
- The top row has a pinned-only filter, "clear recent" (it asks first) and the full history window.
- The data is a clipboard history service. Concealed and transient copies are skipped.
- The closed Island shows a short "copied" notice.

## 2. Data sources

The history is kept by the resident launcher (`autark-launcher`), in `$XDG_STATE_HOME/autark/clipboard/history.json`
with images beside it (50 unpinned and 20 pinned copies; copies that a password manager flags are never read, let alone
stored, nor is what is copied in a password manager's window, or text that looks like a password; an unpinned copy goes
after an hour, or at once when the clipboard is cleared of it within a minute; nothing is kept while the history is
paused). When the app that copied closes, the launcher puts the copy back on the clipboard from the history; one that is
cleared while its app is open stays cleared. The Island does not read those files. It asks the launcher over the session
bus:

`org.autark.Clipboard1` at `/org/autark/Clipboard`

| Member | What it does |
|---|---|
| `List() -> s` | The history as JSON, pinned first and then the rest, each newest first: `id`, `kind` (`text`, `image` or `files`), `text` (up to 1000 characters), `image` (path of the picture, or null), `files` (up to 20 paths) and `file_count`, `pinned`, `at` (seconds). |
| `Copy(s id)` | Puts the entry on the clipboard as it was copied (the launcher's own paste logic). |
| `Pin(s id, b pinned)` | Pins or unpins (20 pins at most). |
| `Delete(s id)` | Takes one entry out. |
| `Clear()` | Takes out every entry that is not pinned. |
| `Paused() -> b`, `SetPaused(b)` | Whether new copies are left out of the history; it lasts past a restart. The page's pause button. |
| `Selection() -> (t number, b private)` | Which copy is on the clipboard, and whether it was made in a password manager's window. For clipsend; the page does not use it. |
| `Changed()` signal | The history changed. Call `List` again. |

The page lists the history when it opens and again at each `Changed` (and when the service appears on the bus). When
the page is not the one shown, it holds no proxy, no signal match and no timer. The page has no timer at all.

## 3. Interactions

- **Click** on a card, or **Return** on the highlighted one: copies it, says "Copied" (a notice in the closed Island)
  and closes the card, so the paste is Ctrl+V in the app that had the focus.
- **Up / Down:** move the highlight (it stays on the list); **Ctrl+1–9:** copies the n-th shown card; **Ctrl+P** pins
  and **Ctrl+D** deletes the highlighted card (the launcher's own keys).
- **Typing** opens the search with what was typed; every word must be in the text (or the file paths), whatever the case
  and accents, and matches are bold. Escape closes the search, then the Island.
- **Top row:** the pinned-only filter, "clear recent" and the full history window (`autark-launcher --clipboard`).
  "Clear recent" asks first, inside the page ("Clear recent copies? Pinned ones stay."), and Escape cancels the question.
- **Card buttons:** pin (also a pinned card shows its pin lit) and delete, shown on the card under the pointer and on the
  highlighted one.
- **Looks:** a text that is a colour (`#rgb`, `#rrggbb`, `rgb(r, g, b)`) has a swatch; an image has a thumbnail read on a
  thread of its own; files show their names. `island-clipboard.toml` with `compact = true` makes cards one line each,
  and a compact card opens under the pointer, without a timer.

## 4. What we reuse

The launcher's history (formats, caps, secrets rules, paste logic), the Island's page contract, `grid::fold` for the
search, and the Island's own card, button and caption styles.

## 5. Where we differ on purpose

- **No source app and no edit-image button.** The history keeps neither (Wayland does not tell who copied), and the
  Island has no editor; an image can be opened from the full history window.
- **A click copies and closes; it does not paste.** Wayland gives a program no way to paste into another one without a
  permission, so the page goes as far as the launcher already goes: the copy is on the clipboard.
- **Ctrl+1–9, not Command+1–9** (Option+Command is the module shortcut on the Mac; here Super+Alt opens the page).
- **The "copied" notice** goes through the Island's notice queue and shows in the closed Island as the card closes.
- **The service must be running.** If the launcher is not on the bus, the page says "The clipboard history is not
  running" and picks up the history when the launcher appears.

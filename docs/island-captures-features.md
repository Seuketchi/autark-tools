# The Island's Recent captures page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Recent captures page in its notch-style island.
The owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what
the page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **A rail of cards** for the last 12 screenshots and recordings. Each has a thumbnail, the kind, a name and a relative
  time ("5 min ago"), a primary button (reopen the screenshot's preview, or open the recording) and delete. The top row
  has "clear all" (it asks first).
- **Right after a screenshot,** its quick preview lives on this page, with a toolbar for edit, copy, save, discard, copy
  text and drag out, plus keys for each.
- **A capture chooser** can sit around the camera: screenshot, recording, text (OCR) and colour, on keys 1–4, with audio
  and mic toggles for a recording.
- **Data:** an index of recent captures. The page reads it when shown and does not poll.

## 2. Data sources

There is no index. `autark-shot` writes ordinary files, and the page reads the two folders it writes to:

| Folder | What is in it |
|---|---|
| `folder` in `~/.config/autark/shot.toml` (`~/` is the home folder), else `~/Pictures/Screenshots` | `Screenshot <date> at <time>.png` |
| `~/Videos/Screen Recordings` | `Screen Recording <date> at <time>.webm` |

A file counts by its extension: `png`, `jpg`, `jpeg`, `webp` are screenshots; `webm`, `mp4`, `mkv` are recordings.
Anything else in the folders, and anything that is not a plain file, is ignored. The 12 files that changed last, across
both folders, are the cards; two that changed in the same second are ordered by name, so the rail does not shuffle.

The folders are read when the page opens (on a thread of its own), and while the page is the one shown a
`gio::FileMonitor` on each folder says when a file is created, deleted, moved or finished writing. That is inotify: no
timer. A recording that is still being written does not trigger a read for each write, only when it is closed. A change
during a read makes one more read after it. When the page is closed the monitors are cancelled and the cards and
thumbnails are dropped.

## 3. Interactions

- **A card:** a thumbnail (a screenshot's picture scaled on a thread of its own; a film glyph for a recording), the kind,
  the date and time from the name, and how long ago ("just now", "5 min ago", "2 h ago", "3 d ago"). The full path is in
  the name's tooltip.
- **Open** (the button, or a click on the thumbnail): opens the file in the app the system has for it
  (`gio::AppInfo::launch_default_for_uri`), and closes the card.
- **Copy the picture** (screenshots only): puts the picture on the clipboard (`gdk::Clipboard`), says "Picture copied"
  and closes the card.
- **Trash:** `gio::File::trash`, so the file can be got back from the trash.
- **Clear all** (top row): asks inside the page ("Move these 12 captures to the trash?"), and then trashes the cards that
  are shown, and nothing else in the folders. Escape cancels the question.
- **The capture row** (above the rail): Screen, Area, Record, Text, Colour, on the keys **1 to 5**. Each runs
  `autark-shot screen | area | record | text | pick`, after the card has hidden so that it is not in the picture. Record
  stops a recording that is running, as running `autark-shot record` again does.
- **The wheel** over the rail moves it sideways.

## 4. What we reuse

`autark-shot`'s folders and file names, the Island's card, button and caption styles, `tiles::run_after_hide` (hides the
card, then runs the tool), and the Clipboard page's relative time and thumbnail reader.

## 5. Where we differ on purpose

- **No quick preview, no editor.** The reference keeps a screenshot's preview on this page, with edit, save, discard,
  copy text and drag out. We have `autark-shot`'s own thumbnail for a few seconds after a capture, and no editor in the
  Island: open the file (it opens in `autark-viewer` if that is the default for pictures).
- **No audio or microphone switches in the row.** `autark-shot` takes them from `shot.toml` (`record_audio`).
- **The chooser has five choices, not four:** the area capture is separate from the whole screen.
- **Keys 1–5 work on this page only;** nothing is bound system-wide for a capture here.
- **A folder that is missing is not watched,** since GIO polls for a folder that does not exist. It is read again, and
  watched, the next time the page opens.
- **Files made by other tools are shown** if they are in those folders and look like a picture or a video, since there is
  no index that says otherwise.

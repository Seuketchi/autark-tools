# The Island's Downloads page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Downloads page in its notch-style island. The
owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what the
page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **The watched folder** (`~/Downloads` by default, changed from the top-row menu). The page lists cards, newest first:
  in progress (the name, the percentage or a spinner, and the bytes so far), and finished (a check; click to open,
  reveal, and add to the shelf). It also lists the folder's files, up to 200.
- **Data:** the folder is watched for changes. Partial files are recognised by `.part`, `.crdownload` and `.download`.
  Browsers' progress reports and "download finished" announcements are used where the system has them.
- **Finish and failure:** a partial file whose final file appears is finished. One that disappears without a final file
  has failed. An untouched partial stops counting as active after 120 s.
- **Closed Island:** an arrow, the name, a thin bar and the percentage while something downloads. A notice when a
  download finishes.

## 2. Data sources

Only the folder, through a `gio::FileMonitor` (inotify, with `WATCH_MOVES` so that a rename arrives as one event with
both names). It is the **one watch that stays on while the Island is closed**: the sign in the closed Island and the
"Downloaded …" notice need it. The page has no timer for it and no polling: progress is read from the file events.

- **A partial** is `name.ext.part` (Firefox, which also leaves an empty `name.ext` that the list hides until it is done),
  `name.crdownload` (Chrome) or `name.download`. Up to 32 are followed, by file size.
- **Finished** when the partial is renamed to anything that is not a partial (Chrome's final name need not be the partial's
  own), or deleted while the file it was becoming is there and not empty. **Failed** when it is deleted and that file is not
  there. A failure is shown as "Interrupted: name" on the page until it is closed.
- **Stale:** a partial not written to for 120 s stops counting as active (no spinner, "Stalled", and it leaves the sign).
  One one-shot timer waits for the first active partial to turn stale; it exists only while one is active.
- **Rate limit:** a growing file makes many events; the page takes its size at one in half a second, from the events
  themselves.
- **At start** the folder is read once, for downloads already in progress (a partial written more than 120 s ago is
  stalled). The list of files (the 200 newest, no folders, no dot files) is read when the page opens and again, off the
  main thread, after a file is created, removed or renamed while it is open.
- **The folder:** `island-downloads.toml` (`folder = "/path"`, or under `~/`), else the XDG download folder, else
  `~/Downloads`. A folder that is not there is tried again when the page opens.

## 3. Interactions

- **Cards in progress** (top of the list): a spinner, the name and the bytes so far.
- **A file** (two columns, newest first): its type's icon, name, size and how long ago; a click opens it (`xdg-open`) and
  closes the Island; the folder button shows the folder in Files (`autark-files <folder>`).
- **The top row** has a button with the folder's name; it opens a folder dialog and keeps the choice in
  `island-downloads.toml`.
- **The closed Island** says "name · 12.4 MB" for one download, or "3 downloads · 80.2 MB", while something is active.
  When one finishes the strip says "Downloaded name".

## 4. What we reuse

`autark_common::launch` to open files and Files, the Clipboard page's relative time and the System page's size
formatting, the Island's card, caption and button styles.

## 5. Where we differ on purpose

- **No percentage and no thin bar:** a partial file does not say how big it will be, and these tools read no browser's
  own progress. The card has a spinner and the bytes so far, and the sign says the bytes.
- **No browser announcements.**
- **Add to the shelf:** the pin button on a card writes the file into the Files shelf (`shelf.json`) and shows that page. It adds one file at a time.
- **A finished download is not a card of its own:** it is the first file in the list, with its age.
- **A last progress figure can be half a second old** until the next event or the finish, since nothing runs between
  events.

# The Island's Files page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a shelf in its notch-style island: files, text and
links are dropped in, wait there, and are dragged or shared out later. The owner wants ours to match it feature for
feature. This file is the list, written in our own words after reading what the page shows, where its data comes from and
how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **A rail of tiles**, sideways. Each tile has a thumbnail (or an icon, or the start of a text) and a title, a pin badge,
  and a remove button when the pointer is on it.
- **In:** drop files, text or links on the page, or on the closed Island (which opens on this page). Dropping onto a tile
  makes a pile of the two; a double click opens a pile.
- **Out:** a click selects; the selection is dragged to another app, and what the app accepted leaves the shelf.
- **The context menu:** pin, open, open with, share, reveal.
- **The top row:** a hint, or "n selected"; tools (zip, compress or convert media, extract text); share; trash, which
  asks before clearing all.
- **Data:** a stored list. Files are followed if they move. Nothing polls.

## 2. What we build

| Feature | Ours |
| --- | --- |
| Data | `$XDG_STATE_HOME/autark/shelf.json` (private: 0600 in a 0700 folder), written whole after each change through a temporary file. A file that cannot be read is kept as `shelf.json.bad` and the shelf starts empty. Up to 60 tiles, 40 things in a pile, 20,000 characters in a text. |
| Tiles | A file (thumbnail for pictures, else the type's icon, the kind below the name), a text (its first lines), a link (the address without its scheme), a pile (the number of items, the first two names). Pinned tiles come first, then the newest. The same file, link or text added again moves its tile to the front instead of making a second. |
| Missing files | A file that is no longer at its path is greyed with "Missing". It is looked at when the page is drawn; nothing watches. |
| In | The page and the closed Island (through the Island's root drop target: `accepts_drop` / `drop_value`) take file lists, single files and text. Text is read as a list of `file://` addresses (files), lines that are all web or mail addresses (links) or else one text. A plus button opens a file dialog. The Downloads page has a pin button on each file card that puts it on the shelf and shows this page. |
| Piles | A drop onto a tile joins it to a pile that takes its place; onto a pile it joins that pile. What is dropped is taken off the shelf if it was on it, so dragging a tile onto another moves it. Double click opens a pile (a back button and Escape go back); "Spread out" in the menu puts its items back in place; "Make a pile" in the menu piles a selection. A pile left with one thing gives it back to the shelf. |
| Selection | Click selects one, Ctrl+click flips one, Shift+click takes a range from the last click, Ctrl+A selects all, Escape lets go (after closing the question). Delete or the trash button removes the selection. |
| Out | A drag from a selected tile carries the whole selection (an unselected tile is selected first): files as a file list, and texts and links as text, one to a line. When the drag ends accepted, the dragged tiles leave the shelf, but pinned ones stay. |
| Double click, Return | A file or link opens with the system's program, text is copied, a pile opens. |
| Context menu | Pin or Unpin; Open; Open with… (the programs for the file's type); Show in Files; Copy (links and texts); Spread out (a pile); Make a pile (when several are selected); Remove. |
| Top row | The hint ("Drag to take out", or "n selected", or "A pile"); zip (shown when the selection has files): runs `autark-archive compress` beside the files, one archive for each folder they are in; plus; trash: it removes the selection, or with none selected asks "Clear n tiles? Pinned ones stay." before clearing. |
| Idle | No timer and no watch. The file is read when the page opens, and the tiles and thumbnails are let go when it closes. |

## 3. What does not match

- **Share:** the reference has a share button and menu entry. There is no share service on this desktop, so ours has none;
  dragging out to the other app, and "Show in Files", do the work.
- **Compress or convert media, extract text:** not built. Zip is the one tool, through the archive tool's command line;
  media conversion and text extraction would need tools we do not carry.
- **Zip is asynchronous:** it is launched and the archive tool reports itself; the shelf does not add the result.
- **Following moved files:** the reference follows a file if it moves. Ours marks it "Missing" and leaves it there.
- **Open with** lists up to 8 programs for the file's type and does not offer a chooser for others.
- **One file at a time from Downloads:** the pin button there adds the one file.

## 4. How it is tested

- Unit tests (`cargo test -p autark-bar files`): the store round-trip (permissions, the temporary file left behind, a bad
  file set aside), the order and the limits, the same thing added twice, pile merge and expand, a pile left with one,
  what leaves the shelf when pinned, ids read from a file, the selection rules (click, Ctrl, Shift both ways, select all,
  letting go), dropped text read as files, links or text, and tile titles.
- What a drop turns into is tested on the values a drop gives (`contents_of`); the look harness's `wf.py` cannot
  drag, so a real drag from autark-files onto the Island has not been driven there.
- Shots: `NAME=island-files ISLAND_PAGE=files PREP=files tests/look/shoot.sh bar dark` (a pinned note, a picture, a PDF,
  a link, a pile and a missing file).

# The Island's Scratchpad page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a Scratchpad page in its notch-style island. The
owner wants ours to match it feature for feature. This file is the list, written in our own words after reading what the
page shows, where its data comes from and how it behaves. **Nothing here is its code, its wording or its assets.**

## 1. What the reference page is

- **A plain-text Markdown editor** with up to 12 pads as tabs (a "+" adds one). Pads can be renamed, closed (closing one
  with text asks first), exported and cleared (with undo).
- **Tools:** a formatting bar (bold, italic, strike, heading, lists, quote, code, link) and a preview in which
  checkboxes can be clicked. Copy all.
- **Keys:** new pad, close pad, find, next, previous, toggle preview. Lists continue on their own.
- **Storage:** one JSON file. Saves wait 0.8 s and happen on close. A retention setting can clear old pads.

## 2. Data sources

Nothing but one file: `$XDG_STATE_HOME/autark/scratchpad.json` (`~/.local/state/autark/scratchpad.json` if the variable is
not an absolute path). It holds `{"active": n, "pads": [{"id", "name", "text"}]}`, is written whole to a temporary file
and renamed over the old one, and is private to the user (file 0600, folder 0700). A file that cannot be read is kept as
`scratchpad.json.bad`, never overwritten, and the page starts with one empty pad.

Limits: 12 pads, names of 40 characters, 1,000,000 bytes of text in a pad (a longer paste is cut, and the strip says so).
There is always at least one pad: closing the last one empties it.

**Saving:** an edit starts a one-shot of 0.8 s, a later edit starts it again, and the file is written when it fires. The
file is also written when the page stops being the shown one (the Island closes, another page is picked), when another
pad is picked, and when a pad is added, closed or renamed. With nothing edited there is no timer. The page has no other
timer and holds no connection: it is a file and widgets.

## 3. Interactions

- **Tabs** (a row that scrolls): a click picks a pad; the picked one has a × to close it. A double click on a tab, or
  F2, renames it (a row with the name appears; Return or Rename keeps it). "+" (Ctrl+T) adds a pad, until there are 12.
- **Close** (× or Ctrl+W): a pad with text asks "Close "Name" and delete its text?" in the row under the tools; an empty
  one just goes.
- **The editor** is a text area that wraps. **Return at the end of a list line goes on with the list**: `- ` and `* `
  and `+ ` bullets, `1. ` numbers (counting up), and `- [ ] ` tasks (the new one is unchecked). Return on an empty
  marker ends the list.
- **The marks bar** inserts Markdown: bold `**`, italic `*`, strikethrough `~~`, code `` ` `` (around the selection, or
  as a pair with the cursor between them), heading (the line goes `#`, `##`, `###`, plain), bullet, numbered, task and quote
  (the line gets the mark, or loses it), and a link `[text](https://)` with the cursor in the address.
- **Find** (Ctrl+F): a row with a field, previous and next. It ignores case, finds as you type from the cursor, and goes
  round the end. Ctrl+G goes on and Shift+Ctrl+G goes back, in the pad or in the field. Escape closes the row.
- **Preview** (the eye button or Ctrl+Return): headings, bold, italic, strikethrough, code, links (web and mail addresses
  only, opened with the default program), bullets, numbers, quotes, rules, fenced code and tasks. **A click on a task's box
  flips it in the text** (and so in the file). Escape goes back to the editor.
- **Copy all** puts the pad's text on the clipboard and says "Copied". **Export** asks where to put `<name>.md` with a
  file dialog (starting in Documents), and says where it was saved.
- **Clear** empties the pad and offers Undo in the row under the tools, which stays until the next edit or another pad
  is picked.

## 4. What we reuse

The Island's button, entry and caption styles, the strip's notices, and `gtk::TextView`, `gtk::FileDialog` and Pango
markup.

## 5. Where we differ on purpose

- **No retention setting** that clears old pads: the pads stay until they are closed or cleared.
- **No link button that opens an editor** for the address: the button inserts `[text](https://)` with the cursor in
  the address.
- **The preview shows a subset of Markdown** (above): no tables, no images, no nested quotes, no HTML.
- **Saving on quit:** the bar writes the pad when the page stops being shown, but a bar that is killed with the page
  open loses at most the last 0.8 s of typing.
- **The export dialog is a window of its own**, with no parent: the Island is a layer surface, which GTK can't hand to
  the desktop portal (see `file-picker.md`). It is the GTK file dialog (through the portal where there is one); where it
  cannot be shown, nothing is exported and the pads are unharmed.

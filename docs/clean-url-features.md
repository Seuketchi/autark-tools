# Clean URL: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) takes tracking parameters off links copied to the clipboard.
This file is the list, written from the owner's description: **nothing here is its code, its wording or its list**.

## What we build

In `crates/autark-launcher`, which owns the clipboard watcher (`url_clean.rs`, hooked in `main.rs`'s `arrived`).

- **Only a lone link is touched.** A copy that is one `http` or `https` link and nothing else (no spaces inside, no second line;
  spaces or a newline around it stay). Text that has a link in it, `mailto:` and the rest are left alone.
- **Only named parameters are removed**, by the list in `crates/autark-launcher/data/tracking-params.txt` (`utm_*`, `fbclid`,
  `gclid`, `msclkid`, `igshid`, `mc_eid`, `_hsenc`, `pk_*`... one per line, `*` at the end for a prefix, `#` for comments).
  Everything else of the link (the order, the spelling and the encoding of what stays, the fragment) is kept character for
  character; a query left empty loses its `?`.
- **Your own names** go in `~/.config/autark/tracking-params.txt`, the same format, and add to the shipped list.
- **The setting** is `clean_url` in `~/.config/autark/launcher.toml`: `"auto"` (the default), `"ask"` or `"off"`. It is read as
  each copy arrives, so a change applies at once.
  - `auto`: the clipboard gets the clean link at once, and the history keeps the clean link, not the original.
  - `ask`: the original stays, and a notification ("This link has tracking in it", with a **Clean link** button) offers to clean
    it. Pressing it puts the clean link on the clipboard, if the clipboard still holds the link that was asked about. Closing it
    or ignoring it for 30 seconds leaves things as they are.
  - `off`: nothing is changed.
- Only the latest copy of what arrives together is cleaned, so a quick second copy is not overwritten by the first one's clean link.

## Where we differ on purpose

- **No Settings pane yet**: the setting is a line in `launcher.toml` until Settings (another crate) gets a switch for it.
- **The list is short and global**: parameters that mean different things on different sites (`ref`, `source`, `tag`) are not in
  it; the person can add them in their own file.
- **Picking an old entry that still has trackers out of the history copies it, and the watcher then cleans that copy** (in `auto`).

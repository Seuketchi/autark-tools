# The Island's Now Playing page: what the reference does, and what we build

Vorssaint's Now Playing card (`refs/vorssaint-now-playing-wide.png`) shows the track, a progress bar with the time left, the
buttons, the volume with an output picker, a "Music" source picker and Lyrics and Up next buttons. Nothing here is its code,
wording or assets; this is the list from looking at the picture.

| Piece of the reference | Ours | Where it comes from |
|---|---|---|
| Cover, title, artist and album | yes | MPRIS `Metadata` |
| Progress bar, `0:00` and `−3:09` (time left) | yes | the local clock in `mpris.rs` (never polled), `mpris::remaining` |
| Seeking | the bar is a slider when the player says `CanSeek` (and takes commands), and the track has a length and an id; else a plain bar | MPRIS `SetPosition` |
| Previous, play/pause, next | yes, greyed without `CanControl` | MPRIS |
| Volume slider | yes, only if the player has a `Volume` | MPRIS `Volume` |
| Space plays and pauses | yes | `pages/mod.rs` (existing) |
| Source picker ("Music ⌄") | the player's name; a menu of "Automatic" and the players, with the arrow, when two or more are on the bus | `org.mpris.MediaPlayer2.*` names; the choice is kept while that player is there |
| Output picker beside the volume | a menu of the outputs, only when there are two or more; choosing one makes it the default output | PipeWire through `autark_common::audio` (`wpctl set-default`) |
| Lyrics | a button, only when the track has lyrics; it shows them in place of the cover and buttons | `xesam:asText` in the metadata |
| Up next | a button, only when the player has a list of tracks with some after the current one; it lists up to 12 | the `TrackList` interface (`Tracks`, `GetTracksMetadata`) |

| Shuffle | a toggle left of the buttons, lit while shuffle is on; only when the player has a `Shuffle` property and takes commands | MPRIS `Shuffle` (read, and set when pressed) |
| No player running | "Nothing is playing" and a button "Open <app>", where <app> is the default for music files (`audio/mpeg`, then FLAC, then Ogg); no app set, no button | `gio::AppInfo::default_for_type`, started in its own scope (`autark_common::launch`) |

A button with nothing behind it is hidden, not drawn dead.

## Where we differ on purpose

- **The page opens on a face**, a small card (352 wide) with the art, the title, play/pause, next and the icons of the
  other pages (Clipboard, Files, Recent captures, Scratchpad, Manor, all pages). Everything in the table above is on the
  whole player, which a click on the art opens; Escape goes back to the face, and the page shows the face again the next
  time it opens. With no player there is no face.
- **A click on an end of the closed Island opens that end's page**: the song is at the left and a timer at the right, in
  the closed capsule and in the strip alike. With one thing on, either end opens it.
- **Closed, the capsule shows the song at its left** as a round cover (the app's icon without one) and the title, with
  no wave, so that nothing moves at rest. The wave is in the strip, with the pointer on the Island.

- **Lyrics and Up next depend on the player.** Few MPRIS players give lyrics (`xesam:asText`) or a track list; for those
  the buttons are not there. We do not fetch lyrics from the network and we do not keep a queue of our own.
- **The list is read, not watched closely.** It is read when a player appears, and again when it says its list changed
  (`TrackAdded`, `TrackRemoved`, `TrackListReplaced`, a change of `Tracks`); at most 40 tracks are asked for, 12 are shown.
- **A chosen player stays shown** while it is on the bus, even when another one plays; the bar's strip and the closed
  Island's sign follow the same choice. "Automatic", the first line of the menu and the start, shows the player that
  plays. When the chosen one leaves, the player that plays is shown again. Nothing is remembered between runs.
- **A seek is sent when the slider rests** (150 ms), not for every pixel of a drag; the times follow the slider at once.
  A drag stays with the track it began on: when the track changes under the pointer, the rest of the drag seeks nothing.
  A seek stops a second short of the end, so a drag to the end does not skip the track. The position is then read once,
  as not every player says `Seeked`. Arrow keys move 5 s, the page keys 30 s.
- **The output picker hides with one output.** PipeWire's list is watched only after the page has been shown once.
- **Menus are surfaces of their own**, so while one is open the page sends `PageEvent::Hold(true)` and the Island does not
  close itself four seconds after the pointer left the card. (`pages/mod.rs`: the Now Playing adapter now passes the page
  its event channel.)
- **With no player the page is still there** when an app is set for music (it is last in the order, so the card does not
  open on it); with none set it is not offered, as before.
- **Left out:** a repeat toggle, lyrics that scroll with the song, and a queue you can edit.

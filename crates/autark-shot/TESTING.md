# How autark-shot's screenshot fixes (#72) are checked

Unit tests (`cargo test -p autark-shot`):

- `area.rs`: which handle, side or inside a press is on, what a drag of each makes of the area, the screen edges, the
  arrow keys and the cursor names.
- `main.rs`: `save_png` / `save_problem` (a full disk, a folder that can't be written, numbering); `store` + `report_with`
  against a **stand-in notification daemon** (a private peer-to-peer D-Bus connection, no session bus is touched): a failed
  save sends a notice, the same failure on several outputs sends one, different failures share one, markup is escaped,
  nothing wrong sends nothing; `copied` never says "copied" of a failed clipboard copy; a picture that was neither saved
  nor copied has no thumbnail (`Stored::anywhere`). The stand-in's socket is in a `/tmp/autark-shot-bus-*` folder of its
  own, removed with it.
- `options.rs`: `record` and `read_text` are for one run and never stored. `thumb.rs`: the lifetime rule.

In the hidden test session (`tests/look/session.sh`: private bus, HOME and headless Wayfire; nothing touches the real
desktop), once in `light` and once in `dark`, with `autark-shot` driven through `wf.py` (drag, click, key):

- F23: `shot.toml` with `folder = "/proc/nowhere"`, then `autark-shot screen`: `dbus-monitor` saw a
  `Notify("Screenshot not saved", "Couldn't save to /proc/nowhere: …")`.
- F24: `autark-shot options`, draw an area, click Record (area), later `autark-shot stop`: a `.webm` in
  `~/Videos/Screen Recordings` and the "Recording the screen" and "Screen recording saved" notices. Options > Sound
  off, Record: `shot.toml` has `record_audio = false` and no audio was opened.
- F25: draw 300,200–700,500; drag the bottom right handle to 760,540; drag the inside by (50,30); arrows
  (Right, Right, Down, Shift+Left, Ctrl+Right); Capture saved a 461 × 340 picture, which is what the arithmetic gives.
- Preview: `autark-shot screen` with the pointer resting where the thumbnail appears: the old build stayed until it was
  killed (211 s), the new one exits at 5.1 s.

Both themes passed every step above.

Record after the Options menu (#72 follow-up; light, the same session with `WLR_RENDERER=pixman` and no blur): a click on
Record while the menu is open only closes the menu, as a click anywhere outside it does. Once it is closed, by that
click, by Options again or by Escape, with or without a tick changed first, the next click on Record records with the
pointer still, straight away or a second later, whether the pointer jumped or glided there. The earlier note here, that
it did nothing until the pointer moved, did not reproduce; the click that closes the menu is the likely reason for it.

Not checked: the real desktop; several outputs (the session has one: the one-notice rule is a unit test); recording
with sound on a machine that has an audio device (the session has none: the recording still saved, the sound is the
existing code); a clipboard copy that fails (no way to make one fail here: `copied` is a unit test); the cursor
shapes over the handles (set from the same `hit` the drag uses, but not seen).

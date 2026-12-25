# The Island's Timer page: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a timer page in its notch-style island. The owner
wants ours to match it feature for feature. This file is the list, written from the owner's description of it (the plan in
`island-modules-plan.md`, section 3, T11): **nothing here is its code, its wording or its assets**.

## 1. What the reference page is

- **Modes as tabs:** a timer, a Pomodoro and a stopwatch.
- **A ruler for the timer.** From 1 minute to 3 hours, set by dragging, scrolling or the arrow keys.
- **A Pomodoro with its values in menus:** focus, short break, long break, a long break every N sessions, and how many
  sessions.
- **What runs.** A big clock, pause and resume, the next phase, cancel, and "session x of y".
- **A sign in the closed Island** while something runs, and a notice when it finishes.

## 2. What we build, and where it lives

| Piece | Where |
|---|---|
| The state: the timer, a Pomodoro run, the stopwatch | `$XDG_STATE_HOME/autark/clock.toml`, written by `autark-clock` only, read by the clock's window and by the page |
| Doing things | `autark-clock timer start <secs> [label]`, `timer pause`, `timer resume`, `timer cancel`, `pomodoro start [focus short long every total]`, `pomodoro next`, `pomodoro cancel`, `stopwatch start`, `stopwatch stop`, `stopwatch reset` |
| Ringing | a systemd user timer unit per countdown (`systemd-run --user --on-active`), as the clock's timer already did: it rings with the bar and the window closed |
| The Pomodoro going on by itself | the ring command of a phase (`autark-clock ring <label> pomodoro`) starts the next phase's countdown before it plays the alert, so a run goes on with nothing else running |
| The page | `island/pages/timer.rs` (and `timer.css`) |

The stopwatch is stored as the instant it was started and what it had counted before, so it keeps counting with the window
and the bar closed and reads the same everywhere. The laps remain the window's own.

The state file is all optional: a `clock.toml` from before this page (alarms, and a timer with three fields) still reads.
The page reads the file itself, in a few lines, because the bar has no TOML crate; the clock writes it with its own.

## 3. Interactions

- **A plain timer opens on a face**, a small card (352 wide) with the time left, pause or resume, stop and the icons of the
  other pages. A click on the clock at its left opens the whole page, with the tabs; Escape goes back to the face, and the
  page shows the face again the next time it opens. The setups, a Pomodoro and the stopwatch have no face.
- **Tabs** at the top choose the mode. The page opens on what is running (a Pomodoro, else a timer, else a stopwatch that
  runs), and otherwise on the mode it was left on.
- **Timer setup:** the amount ("25 min", "1 h 05") with Start, and the ruler under it: drag it, scroll over it (one
  minute a step), or use Left/Right (1 min), Up/Down (5), Page Up/Down (10), Home and End (1 min and 3 h). Return starts.
  The marks are named every half hour.
- **Pomodoro setup:** five menus (focus 15–90 min, short break 3–20, long break 10–45, "long every" 2–6 sessions,
  1–8 sessions) and Start.
- **Running:** a big `mm:ss` (or `h:mm:ss`), its name or the Pomodoro's "session x of y", Pause or Resume, Next phase (for a
  Pomodoro) and Cancel. A timer that has run out says "Time's up" until it is cleared.
- **The Pomodoro's order:** focus, a short break, focus, ... and a long break after every Nth session. The run ends after
  the last focus session, with no break after it.
- **Stopwatch:** a big reading, Start/Stop and Reset.
- **The sign in the closed Island** (at its right end, the icon last): the time left as `12m` (a minute at a time) or `45s` (a second at a time under a
  minute) with an alarm icon, a pause icon while paused, or a running stopwatch's reading the same way. A timer that runs
  out gives a notice in the strip.
- **No ticking for nothing.** With the page open and something running, one tick a second; with the Island closed, one
  timer set to the moment the sign next changes; with nothing running there is none. The page watches `clock.toml` with a
  file monitor, which wakes it only when the file changes.

## 4. Where we differ on purpose

- **The counting is the clock's, not the Island's.** Whatever starts a timer (the page, the window, the command line) is
  seen by the others, and the ringing never depends on the bar being up.
- **A paused timer stops its systemd unit** and keeps what was left; resuming starts a new unit for that time.
- **A Pomodoro goes on to its next phase when one rings**, without asking: the next countdown starts at once. Cancel ends
  the run, and Next phase moves on early.
- **The Pomodoro's values are not kept** between runs (nothing remembers the last choice); the menus open at 25, 5, 15,
  4 and 4.
- **A menu is a pop-up of its own** (a button with a list of the values), which is a surface apart from the Island: while one
  is open the page sends `PageEvent::Hold(true)`, so the Island does not close itself four seconds after the pointer has
  left it. (A shared change: the event is new in `pages/mod.rs` and `mod.rs`.)
- **Left out:** sounds to choose from (the clock rings with the alert it always had), a Pomodoro that waits for the person
  between phases, and a timer's name typed in the page (the command line takes one).

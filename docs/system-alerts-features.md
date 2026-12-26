# System alerts: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) tells the user when the machine is under strain:
sustained CPU load, high temperature, memory pressure, a nearly full disk and a low battery, one notice for each episode.
The owner wants ours to match it. This file is the list, written in our own words. **Nothing here is its code, its
wording or its assets.**

## Where each alert lives

| Alert | Where | How it wakes |
| --- | --- | --- |
| Memory pressure | `autark-stats` `psi.rs` (already there) | A kernel pressure trigger on the apps' `memory.pressure`: the thread sleeps in `poll` until the kernel fires. A notice offers Force quit. |
| Disk space (10 % free, 5 % urgent) | `autark-stats` `space.rs` (already there) | A look every 5 minutes (a minute while something is short). A notice offers Free up space. |
| Battery below 10 % | `autark-power` (already there) | Once per discharge, from its battery events; the percentage is `low_battery` in `power.toml`. |
| **CPU overloaded** | `autark-stats` `alerts.rs` (new) | A kernel pressure trigger on `cpu.pressure`; nothing else wakes it. |
| **Temperature** | `autark-stats` `alerts.rs` (new) | A look every 60 s or more: there is no event for a temperature. |

## What the new alerts do

- **CPU overloaded.** A trigger fires when tasks were kept waiting for a processor for `cpu_pressure` percent (50 by
  default) of a ten second window, at most once a window. Triggers that follow each other, each within 15 s of the last,
  are a run; a run of `cpu_minutes` (2) is one notice, "The processor is overloaded", with an **Open Activity** button. A minute without a trigger ends the episode (and takes the notice down); a shorter break does not start a
  second notice. The thread sleeps in `poll` with no timeout while nothing fires, so an idle or a merely busy machine
  costs no wakeups.
- **Temperature.** Every `temperature_check` seconds (60, never less) the hottest processor sensor is read: the `hwmon`
  chips `coretemp`, `k10temp`, `zenpower`, `cpu_thermal` and `soc_thermal`, or else the thermal zones named for the
  package, the processor or the SoC. At or over `temperature_celsius` (90) there is one notice, "The processor is running
  hot", with the reading. It ends when the reading falls 7 degrees below the limit, so a reading that hovers does not
  repeat the notice. A machine with no such sensor starts no timer at all.
- **Thresholds**: `~/.config/autark/alerts.toml` (or `/etc/autark/alerts.toml`), read when the service starts:

  ```toml
  cpu = true                # tell about an overloaded processor
  cpu_pressure = 50         # percent of a ten second window that tasks waited (10 to 100)
  cpu_minutes = 2           # for this long without a break (1 to 60)
  temperature = true
  temperature_celsius = 90  # 50 to 120
  temperature_check = 60    # seconds between looks, 60 to 3600
  ```

  Values outside the ranges are brought inside them, so a typo cannot make the service busy.
- **Open Activity on the cause.** The button of both alerts runs `autark-monitor --cause`: Activity opens its Processor
  page, clears the search, closes Details and picks the app the page's first line names. When the line names no app,
  nothing is picked.
- **Not tied to a watcher.** Autark-stats samples its numbers only while something watches (the Monitor, the Island's
  System page). The alerts are not: they have to work when nobody is looking, so they run on their own wake-ups, the
  kernel's for the CPU and a slow one for the temperature.

## What does not match

- Vorssaint's CPU alert is on utilisation above 90 %. Ours is run-queue pressure, which is the kernel's own "work is
  waiting for a processor" and the only CPU signal it can wake us with. A processor that is busy but has no more to run
  than it can run is not overloaded here and says nothing; one with more to run than it can run says so even if it
  never reaches 100 % in a sample. The default is therefore half a window of waiting, not 90 %.
- The CPU alert needs the kernel to allow a pressure trigger (it does in a user's own cgroup, and for root). Without
  one the alert is off, with a line in the service's log; it never falls back to polling.
- Only the processor's temperature is watched, not the disk's, the graphics card's or the battery's.
- Disk and memory thresholds are the existing fixed ones, and the battery's is in `power.toml`: `alerts.toml` has
  the two new alerts only.
- The notices are plain: one button, Open Activity. Nothing is closed or throttled by itself.

## What it costs

Measured with `autark-stats` on a private session bus (`dbus-run-session`), nobody watching, counting each thread's
voluntary context switches over 45 s: with both alerts off 96 before this change, and with both on 6 (the memory
pressure thread's rechecks, and one from the CPU thread starting). A thread of the `blocking` crate's pool woke twice a
second for good after the disk check's first job, and the temperature look would have added a second one; both looks
now run on a thread of their own that is gone when the look is over, which removes that. A temperature look is a few
small `sysfs` reads once a minute. (`tests/power/measure.sh` is the bar's measurement and does not apply here.)

## How it is tested

`cargo test -p autark-stats` (48 tests): the CPU machine (two minutes of triggers is one notice, a shorter overload says
nothing, a break does not start a second notice and a quiet minute ends the episode), the thread's waits (for ever when
idle, at most the rest of the quiet minute otherwise, and the end when the source is lost), sensors read from fixture
`sysfs` trees (chips, labels, junk readings, thermal-zone fallback, no sensor), the temperature machine's hysteresis,
the config's defaults, ranges and unknown keys, the notices' words, the alert button, and the pressure file search for
the processor. By hand on the private bus: a 50 degree limit made the temperature notice go out with the right words
(its `Notify` call seen on the bus); the CPU trigger opened without complaint. **Not driven:** a real sustained CPU
overload, which needs minutes of load on the machine, so the trigger firing and the notice that follows have been
tested with a scripted source only. No shot: the notices are drawn by autark-notifyd.

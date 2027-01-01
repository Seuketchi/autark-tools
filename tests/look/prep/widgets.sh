#!/bin/sh
# The fake laptop the widget states start on (tests/look/widgets.sh), after settings-base.sh: a pinned note, a location
# for the weather and a made-up reply about it, the widgets switched on, and the fixed clock's library. NOTE is
# checklist, plain or none; WEATHER is on, off or nowhere.
set -eu

vault=$HOME/Notes
mkdir -p "$vault/Garden" "$vault/.autark-notes" "$XDG_STATE_HOME/autark"
note="Garden/Kitchen garden.md"
if [ "${NOTE:-checklist}" = plain ]; then
  cat >"$vault/$note" <<'EOF'
# Kitchen garden

The tomatoes want stakes before the next rain.
Beans went in along the north fence on Saturday.
Save seed from the best okra.
Order twine.
EOF
else
  cat >"$vault/$note" <<'EOF'
# Kitchen garden

- [x] Turn the compost
- [x] Mend the net
- [ ] Stake the tomatoes
- [ ] Fix the tap on the rain barrel
- [ ] Thin the carrots
- [ ] Sow the second row of beans
- [ ] Save seed from the okra
- [ ] Order more twine
EOF
fi
if [ "${NOTE:-checklist}" = none ]; then
  printf 'pinned = []\n'
else
  printf 'pinned = ["%s"]\n' "$note"
fi >"$vault/.autark-notes/state.toml"

if [ "${WEATHER:-on}" != nowhere ]; then
  printf '[weather]\nlatitude = 9.17\nlongitude = 124.73\nplace = "Camiguin"\n' >"$XDG_CONFIG_HOME/autark/notifyd.toml"
fi
printf 'desktop = true\nweather = %s\n' "$([ "${WEATHER:-on}" = off ] && echo false || echo true)" \
  >"$XDG_STATE_HOME/autark/widgets.toml"

# The reply Open-Meteo would give for that day, in its shape.
python3 -I - "$HOME/weather.json" <<'EOF'
import json, sys

day = "2026-12-28"
hours = [24, 24, 24, 24, 24, 24, 25, 26, 27, 28, 29, 30, 31, 31, 31, 30, 29, 28, 27, 26, 26, 25, 25, 24]
codes = [1] * 6 + [0] * 5 + [2] * 6 + [3] * 2 + [80] * 2 + [2] * 3
reply = {
    "current": {"time": f"{day}T16:15", "temperature_2m": 29.0, "weather_code": 2},
    "hourly": {"time": [f"{day}T{h:02}:00" for h in range(24)], "temperature_2m": hours, "weather_code": codes},
    "daily": {
        "time": [day],
        "temperature_2m_max": [31.0],
        "temperature_2m_min": [24.0],
        "sunrise": [f"{day}T05:52"],
        "sunset": [f"{day}T17:31"],
    },
}
with open(sys.argv[1], "w") as out:
    json.dump(reply, out)
EOF

# A clock that stands still, for two shots of one state to be the same picture: preloaded into what draws the time, it
# gives LK_FIXED_CLOCK (Unix seconds) for the time of day. Timers, which run on the other clocks, keep going.
gcc -shared -fPIC -O2 -Wall -o "$FAKE_BIN/clock.so" -x c - <<'C'
#define _GNU_SOURCE
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static time_t fixed(void) {
  const char *at = getenv("LK_FIXED_CLOCK");
  return at ? (time_t)atoll(at) : 0;
}

int clock_gettime(clockid_t clock, struct timespec *out) {
  time_t at = fixed();
  if (at && (clock == CLOCK_REALTIME || clock == CLOCK_REALTIME_COARSE)) {
    out->tv_sec = at;
    out->tv_nsec = 0;
    return 0;
  }
  return syscall(SYS_clock_gettime, clock, out);
}

int gettimeofday(struct timeval *restrict out, void *restrict zone) {
  time_t at = fixed();
  if (!at)
    return syscall(SYS_gettimeofday, out, zone);
  out->tv_sec = at;
  out->tv_usec = 0;
  return 0;
}

time_t time(time_t *out) {
  time_t at = fixed();
  if (!at) {
    struct timespec real;
    syscall(SYS_clock_gettime, CLOCK_REALTIME, &real);
    at = real.tv_sec;
  }
  if (out)
    *out = at;
  return at;
}
C

#!/bin/sh
# What the desktop widgets cost when nobody can see them, from 'tests/look/widgets.sh measure': the sealed sandbox, the
# real clock and stand-ins for the services. It fails unless notifyd does nothing while a window covers the widgets and
# while the session is locked: no surface commit, no CPU tick, and nobody watching autark-stats or autark-manor; so
# too once logind is back, once Wayfire's connection is, and when it is started under a window, never having asked.
# Whenever the widgets are in sight (shown, a window beside them, uncovered or unlocked again, the lock forgotten with
# logind gone) they must commit and watch autark-stats and autark-manor, or the figures say nothing: widgets that
# stopped for good would cost nothing too. A window beside them must slow the stats to 10 s.
# Timeslices (how often a thread ran, which catches a timer too light for a CPU tick) are printed beside those with the
# widgets switched off, to be compared by eye.
#
#   tests/power/widgets.sh [--secs N]      N seconds for each phase (default 60; a timer of a minute needs that)
#
# Build first, as tests/look/widgets.sh says. AUTARK_BIN is where the binaries are.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
secs=60
case ${1:-} in
  --secs) secs=${2:?--secs takes a number} ;;
  "") ;;
  *)
    sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" >&2
    exit 2
    ;;
esac

figures=$(MEASURE_SECS=$secs sh "$here/../look/widgets.sh" measure)
echo "$figures"

# of PHASE NAME: that figure.
of() { echo "$figures" | sed -n "s/^$1 .*\b$2=\([0-9]*\).*/\1/p"; }

failed=0
fail() {
  echo "FAIL: $*"
  failed=1
}
# is PHASE FIGURE VALUE
is() {
  value=$(of "$1" "$2")
  [ "$value" = "$3" ] || fail "$1: $2=${value:-none}, not $3"
}
for phase in shown infront uncovered logind-gone unlocked; do
  for figure in commits stats manor; do
    value=$(of "$phase" "$figure")
    [ "${value:-0}" -gt 0 ] || fail "$phase: $figure=${value:-none}, not above 0"
  done
done
is shown interval 2000
is infront interval 10000
for phase in covered locked logind-back cut-back started; do
  for figure in commits ticks stats manor; do
    is "$phase" "$figure" 0
  done
done
# It read while the connection was cut, or the cut says nothing; and started under a window it never asked.
is cut stats 1
is started asked 0
[ $failed = 0 ] && echo "ok"
exit $failed

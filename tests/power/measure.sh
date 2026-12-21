#!/bin/sh
# What a moving thing in autark-bar costs, measured headless on the look harness's private desktop (tests/look/session.sh:
# its own session bus, HOME and XDG_RUNTIME_DIR, and a headless Wayfire with blur). It never touches the live session, and
# its teardown ends every process of the session, including services the private bus started by itself.
#
#   tests/power/measure.sh [--bin DIR] [--fakes DIR] [--secs N] [--no-blur] SCENARIO
#
# SCENARIO says what is forced on, through stand-in services on the private bus (crates/autark-bar/examples):
#   island        an agent is working             (fake_agents)               -> the Island's pulse
#   kith          Kith is thinking, AI is on      (fake_ai thinking, ai.toml)  -> the bar's Kith face
#   idle          nothing is working, AI is on    (both idle)                  -> what the bar costs at rest
#   media         a player is playing             (fake_mpris)                 -> the Island's stepped sound wave (4 Hz)
#   paused        a player is paused              (fake_mpris paused)          -> the notch with nothing moving: 0
#   all           music, an agent at work and Kith thinking, all at once       -> the worst case: wave + dots + pulse
#   bare          nothing live, no player, AI off                              -> the notch at rest: 0
#   card          a player is paused; the notch is clicked open and closed     -> frames per second DURING the move, the
#                 commits per second with the card open, and 0 again once it has closed
#
# Build first:  cargo build --release -p autark-bar --example fake_agents --example fake_ai --example fake_mpris
# --bin is where autark-bar is (default target/release), --fakes where the examples are (default target/release/examples).
# It prints, over SECS (default 10) after a 6 s settle: the bar's surface commits per second (the wl_surface.commit
# requests of WAYLAND_DEBUG=1, per layer surface) and the CPU milliseconds per second of autark-bar and of Wayfire.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=$ROOT/target/release
FAKES=$ROOT/target/release/examples
SECS=10
while [ $# -gt 1 ]; do
  case $1 in
    --bin) BIN=$2; shift 2 ;;
    --fakes) FAKES=$2; shift 2 ;;
    --secs) SECS=$2; shift 2 ;;
    --no-blur) BLUR=0; export BLUR; shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
SCENARIO=${1:-}
MPRIS=
case $SCENARIO in
  island) AGENTS= AI=idle ;;
  kith) AGENTS=idle AI=thinking ;;
  idle) AGENTS=idle AI=idle ;;
  media) AGENTS=idle AI=idle MPRIS=playing ;;
  paused) AGENTS=idle AI=idle MPRIS=paused ;;
  all) AGENTS= AI=thinking MPRIS=playing ;;
  bare) AGENTS=idle AI=idle ;;
  card) AGENTS=idle AI=idle MPRIS=paused ;;
  *) sed -n '2,24p' "$0" >&2; exit 2 ;;
esac
for f in "$BIN/autark-bar" "$FAKES/fake_agents" "$FAKES/fake_ai" "$FAKES/fake_mpris"; do
  [ -x "$f" ] || { echo "missing $f (build it first)" >&2; exit 2; }
done

AUTARK_BIN=$BIN
LK_SOURCE=$ROOT/tests/look/session.sh
export AUTARK_BIN LK_SOURCE
# shellcheck source=../look/session.sh
. "$ROOT/tests/look/session.sh"
# Everything the session started, or its bus started on its own (autark-ai, activated by the bus, outlives the app that
# asked for it), ends with it; a process that will not end fails the run.
finish() {
  session_stop
  [ -z "$LK_LEFT" ] || { echo "measure.sh: left running: $LK_LEFT" >&2; exit 1; }
}
trap 'finish' EXIT
trap 'exit 130' INT TERM
session_start light || exit 1
case $SCENARIO in kith | idle | all | media | paused | card) echo 'enabled = true' >"$XDG_CONFIG_HOME/autark/ai.toml" ;; esac

# The stand-ins take their names before the bar looks, so the bus never starts an installed service of the same name.
"$FAKES/fake_agents" --private-bus $AGENTS >"$LK_TMP/fake_agents.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
"$FAKES/fake_ai" --private-bus $AI >"$LK_TMP/fake_ai.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
if [ -n "$MPRIS" ]; then
  "$FAKES/fake_mpris" --private-bus $([ "$MPRIS" = paused ] && echo paused) >"$LK_TMP/fake_mpris.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
fi
sleep 1
WAYLAND_DEBUG=1
export WAYLAND_DEBUG
session_run autark-bar
unset WAYLAND_DEBUG
bar=$!
log=$LK_TMP/autark-bar.log
sleep 6

wf() { python3 -I "$ROOT/tests/look/wf.py" "$@"; }

# The commits of the Island's own layer surface in the log from line $1 on, one time (ms of the day) per line.
island_times() {
  isl=$(grep 'get_layer_surface' "$log" | grep '"autark-island"' | head -1 | sed 's/.*\(wl_surface#[0-9]*\), .*"autark-island".*/\1/')
  sed -n "$(($1 + 1)),\$p" "$log" | grep "$isl\.commit" | sed 's/^\[\([0-9:.]*\)\].*/\1/' | awk -F: '{ printf "%.3f\n", ($1 * 3600 + $2 * 60 + $3) * 1000 }'
}

# Runs `card`: opens the notch with a click, closes it with another, and says how many frames each move took.
card() {
  hz=$(getconf CLK_TCK)
  for step in open close open close; do
    n0=$(wc -l <"$log"); b0=$(ticks "$bar")
    wf click 640 12
    sleep 1.5
    b1=$(ticks "$bar")
    island_times "$n0" | awk -v step="$step" -v cpu="$(((b1 - b0) * 1000 / hz))" '
      { t[NR] = $1 }
      END {
        span = 0
        fps = 0
        if (NR > 1) { span = t[NR] - t[1] }
        if (span > 0) { fps = (NR - 1) * 1000 / span }
        printf "move=%s  island commits=%d  first-to-last=%.0f ms  fps=%.1f  autark-bar cpu_ms=%s\n", step, NR, span, fps, cpu
      }'
    if [ "$step" = open ] && [ -z "${seen_open:-}" ]; then
      seen_open=1
      # Open and left alone: what the card costs while it is up (the music page ticks its clock once a second).
      n0=$(wc -l <"$log")
      sleep 5
      echo "card open: island commits/s=$(($(island_times "$n0" | wc -l) / 5))"
    fi
  done
  wf move 640 600
  sleep 3
  n0=$(wc -l <"$log")
  sleep 5
  echo "after closing: island commits/s=$(($(island_times "$n0" | wc -l) / 5))"
}
ticks() { awk '{print $14 + $15}' "/proc/$1/stat"; }
hz=$(getconf CLK_TCK)
[ "$SCENARIO" != card ] || { card; exit 0; }
n0=$(wc -l <"$log"); b0=$(ticks "$bar"); w0=$(ticks "$LK_WAYFIRE")
sleep "$SECS"
n1=$(wc -l <"$log"); b1=$(ticks "$bar"); w1=$(ticks "$LK_WAYFIRE")
sed -n "$((n0 + 1)),${n1}p" "$log" >"$LK_TMP/window.log"

commits=$(grep -c 'wl_surface#[0-9]*\.commit' "$LK_TMP/window.log")
printf 'scenario=%s  commits/s=%s  autark-bar cpu_ms/s=%s  wayfire cpu_ms/s=%s  (blur %s, %ss)\n' "$SCENARIO" \
  $((commits / SECS)) $(((b1 - b0) * 1000 / hz / SECS)) $(((w1 - w0) * 1000 / hz / SECS)) \
  "$([ "${BLUR:-1}" = 0 ] && echo off || echo on)" "$SECS"
grep -o 'wl_surface#[0-9]*\.commit' "$LK_TMP/window.log" | sort | uniq -c | sort -rn | while read -r count what; do
  id=${what%.commit}
  ns=$(grep -o "get_layer_surface(new id [^,]*, $id, [^\"]*\"[^\"]*\"" "$log" | head -1 | sed 's/.*"\(.*\)"/\1/')
  echo "  $((count / SECS))/s  $id  ${ns:-?}"
done

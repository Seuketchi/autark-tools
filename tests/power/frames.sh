#!/bin/sh
# How smoothly the Island and the Control Center move, measured headless on the look harness's private desktop
# (tests/look/session.sh): its own session bus, HOME and XDG_RUNTIME_DIR, and a headless Wayfire at the laptop's 144 Hz
# with the Frost blur and animate settings of the Autark repo's config/wayfire/wayfire.ini. It never touches the live
# session, and its teardown ends every process of the session.
#
#   tests/power/frames.sh [--bin DIR] [--fakes DIR] [--refresh MHZ] [--blur-rule RULE] [--no-blur] [--out DIR] [WHAT]
#
# WHAT is island, cc or all (the default):
#   island   the notch clicked open and shut: a cold first open, then three opens and closes; then a card opened on
#            one page over org.autark.Island1.Open, switched to another and closed (page-open, page-switch, page-close)
#   cc       the Control Center opened and closed three times from its button in the bar
# --refresh is the output's refresh rate in mHz (default 144000), --blur-rule replaces [blur] blur_by_default (to try
# a rule before it goes into wayfire.ini), --no-blur leaves the blur plugin out, --out keeps the logs there.
#
# Build first:  cargo build --release -p autark-bar --example fake_agents --example fake_ai --example fake_mpris
# It prints a line per kind of move, from frames.py: the moves, frames per move, frames per second, late frames (a gap
# of more than 1.5 refresh intervals, a vblank skipped), the outside-click catcher's commits per move, and the client's
# layout and paint time per frame (GDK_DEBUG=frames). The bar runs with WAYLAND_DEBUG=1, GSK_DEBUG=renderer and
# GDK_DEBUG=frames, so the renderer it chose is in its log too. The headless backend renders on the GPU offscreen, not
# to a display: compare runs with each other, not with what the laptop shows. Runs are noisy (the same build and rule
# gave an Island open of 57 to 157 fps on different runs, with other builds sharing the machine), so compare two settings
# in back-to-back runs, alternating them, and twice; the load average is printed with each run for that.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=$ROOT/target/release
FAKES=$ROOT/target/release/examples
REFRESH=144000
RULE='(type is "panel") | (type is "overlay") | (app_id is "org.autark.Settings")'
BLUR=1
OUT=
while [ $# -gt 1 ]; do
  case $1 in
    --bin) BIN=$2; shift 2 ;;
    --fakes) FAKES=$2; shift 2 ;;
    --refresh) REFRESH=$2; shift 2 ;;
    --blur-rule) RULE=$2; shift 2 ;;
    --no-blur) BLUR=0; shift ;;
    --out) OUT=$2; shift 2 ;;
    *) break ;;
  esac
done
WHAT=${1:-all}
case $WHAT in island | cc | all) ;; *) sed -n '2,23p' "$0" >&2; exit 2 ;; esac
for f in "$BIN/autark-bar" "$FAKES/fake_agents" "$FAKES/fake_ai" "$FAKES/fake_mpris"; do
  [ -x "$f" ] || { echo "missing $f (build it first)" >&2; exit 2; }
done

AUTARK_BIN=$BIN
LK_SOURCE=$ROOT/tests/look/session.sh
LOOK=frost
export AUTARK_BIN LK_SOURCE LOOK
# shellcheck source=../look/session.sh
. "$ROOT/tests/look/session.sh"
finish() {
  if [ -n "$OUT" ] && [ -n "${LK_TMP:-}" ]; then
    mkdir -p "$OUT" && cp "$LK_TMP/autark-bar.log" "$LK_TMP/steps.txt" "$LK_TMP/wayfire.log" "$OUT/" 2>/dev/null
  fi
  rm -f "${INI:-}"
  session_stop
  [ -z "$LK_LEFT" ] || { echo "frames.sh: left running: $LK_LEFT" >&2; exit 1; }
}
trap 'finish' EXIT
trap 'exit 130' INT TERM

# The Autark repo's Frost [blur] and [animate], on a 1920x1080 output at the laptop's rate.
INI=$(mktemp /tmp/frames-wayfire.XXXXXX)
plugins="place ipc ipc-rules stipc animate session-lock foreign-toplevel"
[ "$BLUR" = 0 ] || plugins="$plugins blur"
cat >"$INI" <<EOF
[core]
plugins = $plugins
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = 1920x1080@$REFRESH
position = 0,0

[blur]
blur_by_default = $RULE
method = kawase
kawase_offset = 3.5
kawase_iterations = 2
kawase_degrade = 3
saturation = 1.4
alpha_threshold = 0.26
alpha_exponent = 10.0

[animate]
open_animation = zoom
close_animation = zoom
minimize_animation = squeezimize
duration = 200ms
fade_duration = 150ms
EOF
WAYFIRE_INI=$INI
export WAYFIRE_INI
session_start dark || exit 1
echo 'enabled = true' >"$XDG_CONFIG_HOME/autark/ai.toml"

# The stand-ins take their names before the bar looks; a paused player gives the card a page to open on.
"$FAKES/fake_agents" --private-bus idle >"$LK_TMP/fake_agents.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
"$FAKES/fake_ai" --private-bus idle >"$LK_TMP/fake_ai.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
"$FAKES/fake_mpris" --private-bus paused >"$LK_TMP/fake_mpris.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
sleep 1
WAYLAND_DEBUG=1 GSK_DEBUG=renderer GDK_DEBUG=frames
export WAYLAND_DEBUG GSK_DEBUG GDK_DEBUG
session_run autark-bar
unset WAYLAND_DEBUG GSK_DEBUG GDK_DEBUG
log=$LK_TMP/autark-bar.log
sleep 6

wf() { python3 -I "$ROOT/tests/look/wf.py" "$@"; }
steps=$LK_TMP/steps.txt
# GDK stamps its lines in local time, as these are; WAYLAND_DEBUG's are UTC.
echo "# utc-offset $(date +%z)" >"$steps"
step() { echo "$(date +%H:%M:%S.%N | cut -c1-15) $1" >>"$steps"; }
island() { gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.Open "$1" >/dev/null; }
centre=960

if [ "$WHAT" != cc ]; then
  step island-open-cold; wf click "$centre" 12; sleep 1.2
  step island-close; wf click "$centre" 12; sleep 1.2
  for _ in 1 2 3; do
    step island-open; wf click "$centre" 12; sleep 1.2
    step island-close; wf click "$centre" 12; sleep 1.2
  done
  # Over the bus, with the pointer away from the notch, so that hovering plays no part.
  wf move "$centre" 700; sleep 1
  step page-open; island controls; sleep 1.2
  step page-switch; island music; sleep 1.2
  step page-close; island music; sleep 1.2
fi

if [ "$WHAT" != island ]; then
  wf move "$centre" 700; sleep 1
  # The Control Center is the bar's popup as wide as its panel; frames.py reads where its button is from the popup's
  # positioner. Until one has opened, try along the right half of the bar (24 px steps: the button is 32 px wide).
  x=1910
  cc=
  while [ -z "$cc" ] && [ "$x" -gt "$centre" ]; do
    n=$(wc -l <"$log")
    wf click "$x" 12; sleep 0.6
    cc=$(sed -n "$((n + 1)),\$p" "$log" | python3 -I "$HERE/frames.py" cc /dev/stdin || true)
    # Whatever it opened, a click on the empty desktop shuts it.
    wf click "$centre" 700; sleep 0.4
    x=$((x - 24))
  done
  [ -n "$cc" ] || { echo "frames.sh: no Control Center in the bar" >&2; exit 1; }
  wf move "$centre" 700; sleep 1
  for _ in 1 2 3; do
    # shellcheck disable=SC2086
    step cc-open; wf click $cc; sleep 1
    # shellcheck disable=SC2086
    step cc-close; wf click $cc; sleep 1
  done
fi

grep -m1 'Using renderer' "$log" || echo "renderer: not in the log"
printf 'output 1920x1080 @ %s mHz, blur %s, load %s\n' "$REFRESH" "$([ "$BLUR" = 0 ] && echo off || echo "on: $RULE")" \
  "$(cut -d' ' -f1-3 /proc/loadavg)"
python3 -I "$HERE/frames.py" report "$LK_TMP" --refresh "$(awk "BEGIN { print $REFRESH / 1000 }")"

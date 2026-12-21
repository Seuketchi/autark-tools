#!/bin/sh
# Autark's own Wayfire title bars (plugins/autark-decor) in the private headless desktop: shots, and the buttons tried.
#
#   tests/look/decor.sh [frost|linen] [light|dark]      default: both looks, both modes
#
# For each look and mode it loads autark-decor instead of decoration, opens foot (which asks Wayfire for a title bar)
# beside autark-calc (an Autark app drawing its own), and writes to tests/look/out/:
#   decor-<look>-<mode>-active.png     foot focused
#   decor-<look>-<mode>-inactive.png   calc focused
#   decor-<look>-<mode>-hover.png      the pointer on close (the dots show their symbols)
#   decor-<look>-<mode>-live.png       theme.toml switched to the other mode while it runs: the bar follows
# and then tries, printing ok or FAIL for each: dragging the title moves the window, a double-click maximises it, the
# maximise button restores it, the grip just outside the right edge resizes it, minimise minimises it, close closes it.
# Exits 1 if any fails.
#
# Needs the plugin built (meson setup target/autark-decor plugins/autark-decor && ninja -C target/autark-decor; this
# does it when it is missing), `cargo build -p autark-wallpaper -p autark-shot -p autark-calc`, and foot.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

build=$LK_REPO/target/autark-decor
if [ ! -f "$build/libautark-decor.so" ]; then
  meson setup "$build" "$LK_REPO/plugins/autark-decor" >/dev/null
fi
ninja -C "$build" >/dev/null
command -v foot >/dev/null || {
  echo "decor.sh: needs foot (a terminal that asks for server-side title bars)" >&2
  exit 2
}

# Wayfire finds the plugin and its options in the build, not in /usr.
export WAYFIRE_PLUGIN_PATH=$build WAYFIRE_PLUGIN_XML_PATH=$LK_REPO/plugins/autark-decor
out=$here/out
mkdir -p "$out"
ini=$(mktemp /tmp/lk-decor.XXXXXX)
cat >"$ini" <<EOF
[core]
plugins = place ipc ipc-rules stipc move resize foreign-toplevel autark-decor
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = 1280x800@60000
position = 0,0
EOF
export WAYFIRE_INI=$ini
failed=0
trap 'session_stop; rm -f "$ini"; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM

wf() { python3 -I "$here/wf.py" "$@"; }
# A field of the foot window: x, y, width, height (its whole frame), or tiled-edges, minimized, activated.
field() {
  wf view decor-test | python3 -I -c '
import json, sys
v = json.load(sys.stdin)
g = v["geometry"]
f = sys.argv[1]
print(int(g[f]) if f in g else str(v[f]).lower())' "$1"
}
check() {
  if [ "$2" = "$3" ]; then echo "  ok    $1"; else
    echo "  FAIL  $1: got $2, wanted $3"
    failed=1
  fi
}

shot() {
  shots=$HOME/Pictures/Screenshots
  rm -f "$shots"/*.png
  "$AUTARK_BIN/autark-shot" screen >"$LK_TMP/autark-shot.log" 2>&1 &
  pid=$!
  i=0
  file=
  while [ $i -lt 150 ]; do
    file=$(find "$shots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
    [ -z "$file" ] || break
    sleep 0.1
    i=$((i + 1))
  done
  sleep 0.2
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  [ -n "$file" ] || {
    echo "decor.sh: autark-shot saved nothing" >&2
    exit 1
  }
  mv "$file" "$out/$1.png"
  echo "  $out/$1.png"
}

run() {
  look=$1
  mode=$2
  other=dark
  [ "$mode" = light ] || other=light
  echo "$look $mode"
  LOOK=$look session_start "$mode"
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || true
  session_run autark-calc
  session_wait_view calc 15
  # A neutral title, long enough to show it is centred and cut short in a narrow window.
  session_run foot --app-id decor-test --title "Notes — a window Wayfire draws the title bar for" sh -c 'sleep 600'
  session_wait_view decor-test 15
  sleep 1
  wf place calc 70 130 340 540
  wf place decor-test 470 130 700 420
  sleep 1
  name=decor-$look-$mode

  # foot focused (a click in it), then calc (a click in its display), then the pointer on foot's close.
  wf click 800 350
  sleep 0.5
  shot "$name-active"
  wf click 240 230
  sleep 0.5
  shot "$name-inactive"
  if [ "$look" = frost ]; then close_x=$((470 + 24)); max_x=$((470 + 76)); min_x=$((470 + 50)); else
    close_x=$((470 + 700 - 30)); max_x=$((470 + 700 - 66)); min_x=$((470 + 700 - 102))
  fi
  wf move "$close_x" 149
  sleep 0.5
  shot "$name-hover"

  # The look changes while it runs, as Settings writes theme.toml.
  sed -i "s/^theme = .*/theme = \"$other\"/" "$XDG_CONFIG_HOME/autark/theme.toml"
  sleep 2
  shot "$name-live"

  wf drag 800 149 700 199
  sleep 0.5
  check "drag the title: x" "$(field x)" 370
  check "drag the title: y" "$(field y)" 180
  wf place decor-test 470 130 700 420
  sleep 0.5
  wf click 800 149
  wf click 800 149
  sleep 0.5
  check "double-click the title: maximised" "$(field tiled-edges)" 15
  if [ "$look" = frost ]; then x=$((0 + 76)); else x=$((1280 - 66)); fi
  wf click "$x" 19
  sleep 0.5
  check "maximise button on a maximised window: restored" "$(field tiled-edges)" 0
  wf place decor-test 470 130 700 420
  sleep 0.5
  wf drag $((470 + 700 + 3)) 400 $((470 + 700 + 103)) 400
  sleep 0.5
  # foot sizes itself in whole character cells, so a little under 100 px wider.
  w=$(field width)
  if [ "$w" -gt 780 ]; then check "drag the grip outside the right edge: wider" yes yes; else
    check "drag the grip outside the right edge: wider (width $w)" no yes
  fi
  wf place decor-test 470 130 700 420
  sleep 0.5
  wf click "$max_x" 149
  sleep 0.5
  check "maximise button: maximised" "$(field tiled-edges)" 15
  if [ "$look" = frost ]; then x=$((0 + 76)); else x=$((1280 - 66)); fi
  wf click "$x" 19
  sleep 0.5
  wf place decor-test 470 130 700 420
  sleep 0.5
  wf click "$close_x" 149
  sleep 1
  if wf view decor-test >/dev/null 2>&1; then check "close button: closed" open closed; else check "close button: closed" closed closed; fi
  # A second window for minimise, as the first is gone.
  session_run foot --app-id decor-test --title "Minimise me" sh -c 'sleep 600'
  session_wait_view decor-test 15
  sleep 1
  wf place decor-test 470 130 700 420
  sleep 0.5
  wf click "$min_x" 149
  sleep 0.5
  check "minimise button: minimised" "$(field minimized)" true
  session_stop
}

looks=${1:-frost linen}
modes=${2:-light dark}
for look in $looks; do
  for mode in $modes; do
    run "$look" "$mode"
  done
done
exit $failed

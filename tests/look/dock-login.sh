#!/bin/sh
# The dock as a login finds it, with no window open, in a private headless desktop: the pinned apps show, and their room
# is taken on the side the dock is on; a dock set to hide takes none, stays away, and comes for the pointer.
#
#   cargo build -p autark-dock -p autark-shot
#   tests/look/dock-login.sh [light|dark]     prints a line for each side, shown and hiding; exit 1 unless all are right
#
# DOCK=/path/to/autark-dock runs another build of the dock (an older one, to compare).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

trap 'session_stop' EXIT INT TERM
session_start "${1:-light}"

# Three apps of the test's own, so that what is pinned is installed wherever this runs.
mkdir -p "$XDG_DATA_HOME/applications"
for app in one two three; do
  printf '[Desktop Entry]\nType=Application\nName=%s\nExec=true\nIcon=application-x-executable\n' "$app" \
    >"$XDG_DATA_HOME/applications/org.autark.Login-$app.desktop"
done

wf() { python3 -I "$here/wf.py" "$@"; }

# The screen as autark-shot sees it, into $LK_TMP/dock.png.
shot() {
  rm -rf "$HOME/Pictures/Screenshots"
  session_run autark-shot screen
  i=0
  file=
  while [ $i -lt 150 ]; do
    file=$(find "$HOME/Pictures/Screenshots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
    [ -z "$file" ] || break
    sleep 0.1
    i=$((i + 1))
  done
  [ -n "$file" ] || {
    echo "dock-login.sh: autark-shot saved nothing (see $LK_TMP/autark-shot.log)" >&2
    exit 1
  }
  sleep 0.2
  cp "$file" "$LK_TMP/dock.png"
  # It stays on for its thumbnail, over the screen.
  kill "${LK_PIDS##* }" 2>/dev/null || true
  wait "${LK_PIDS##* }" 2>/dev/null || true
  sleep 0.3
}

# length SIDE: how far along that side of the screen what is drawn beside it reaches, in pixels; 0 for nothing. The
# strip at the very edge, which a hiding dock keeps painted, is not counted.
length() {
  shot
  python3 -I - "$here/measure.py" "$LK_TMP/dock.png" "$1" <<'EOF'
import importlib.util, sys
spec = importlib.util.spec_from_file_location("measure", sys.argv[1])
measure = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measure)
image, side = measure.read_png(sys.argv[2]), sys.argv[3]
width, height = image.width, image.height
bare = image.get(width // 2, height // 2)
near, deep = 4, 100
columns = {"bottom": range(width), "left": range(near, deep), "right": range(width - deep, width - near)}[side]
rows = {"bottom": range(height - deep, height - near), "left": range(height), "right": range(height)}[side]
along = [x if side == "bottom" else y for y in rows for x in columns if image.get(x, y) != bare]
print(max(along) - min(along) + 1 if along else 0)
EOF
}

# area: the part of the screen windows may use, as "x y width height".
area() {
  wf call window-rules/list-outputs | python3 -I -c '
import json, sys
reply = json.load(sys.stdin)
area = (reply if isinstance(reply, list) else reply["outputs"])[0]["workarea"]
print(*(int(area[side]) for side in ("x", "y", "width", "height")))'
}

failed=0
# expect WHAT CONDITION...: says so when the condition does not hold.
expect() {
  what=$1
  shift
  "$@" || {
    echo "  wrong: $what"
    failed=1
  }
}

# Icons of 52 px: the dock takes 82 px. Three of them are over 150 px long; a dock with none is under 30.
for side in bottom left right; do
  case $side in
    bottom) taken='0 0 1280 718' edge='640 799' ;;
    left) taken='82 0 1198 800' edge='0 400' ;;
    right) taken='0 0 1198 800' edge='1279 400' ;;
  esac
  for hide in false true; do
    printf 'position = "%s"\nautohide = %s\nmagnify = false\npinned = ["org.autark.Login-one", "org.autark.Login-two", "org.autark.Login-three"]\n' \
      "$side" "$hide" >"$XDG_CONFIG_HOME/autark/dock.toml"
    wf move 640 400
    if [ -n "${DOCK:-}" ]; then
      "$DOCK" >"$LK_TMP/autark-dock.log" 2>&1 &
      LK_PIDS="$LK_PIDS $!"
    else
      session_run autark-dock
    fi
    dock=${LK_PIDS##* }
    session_wait_view autark-dock 15
    sleep 1.5
    got=$(area)
    rest=$(length "$side")
    if [ "$hide" = false ]; then
      echo "$side: windows get $got, the dock is $rest px long"
      expect "the room is not taken (want $taken)" [ "$got" = "$taken" ]
      expect "the pinned apps do not show" [ "$rest" -ge 150 ]
    else
      # shellcheck disable=SC2086 # two numbers
      wf move $edge
      sleep 1
      come=$(length "$side")
      wf move 640 400
      sleep 1.5
      gone=$(length "$side")
      echo "$side, hiding: windows get $got, the dock is $rest px long, $come at the edge, $gone once left"
      expect "a hiding dock takes room" [ "$got" = '0 0 1280 800' ]
      expect "a hiding dock shows before the pointer comes" [ "$rest" -eq 0 ]
      expect "the pinned apps do not come to the pointer" [ "$come" -ge 150 ]
      expect "the dock does not hide again" [ "$gone" -eq 0 ]
    fi
    kill "$dock"
    wait "$dock" 2>/dev/null || true
  done
done
[ $failed = 0 ]

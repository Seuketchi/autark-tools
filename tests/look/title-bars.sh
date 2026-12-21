#!/bin/sh
# The title bar Wayfire draws (its `decoration` plugin) on a window that asks for one, in a private headless desktop.
#
#   tests/look/title-bars.sh <name> [light|dark] [decoration.ini]
#
# writes tests/look/out/<name>.png (1280x800). The window is foot, which asks for a server-side title bar, titled like
# the FigCraft window that showed the problem; light or dark is the colour of what is inside it. The third argument is a
# file with a [decoration] section to add to the private wayfire.ini (none: Wayfire's own defaults, the "before").
# Same rules as session.sh: private HOME, bus and runtime dir, nothing from the desktop this runs on.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

name=${1:?usage: title-bars.sh <name> [light|dark] [decoration.ini]}
content=${2:-dark}
deco=${3:-}
out=$here/out
mkdir -p "$out"

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM

ini=$(mktemp /tmp/lk-ini.XXXXXX)
{
  printf '[core]\nplugins = place ipc ipc-rules stipc decoration\npreferred_decoration_mode = client\n\n'
  printf '[output:HEADLESS-1]\nmode = 1280x800@60000\nposition = 0,0\n\n'
  printf '[place]\nmode = cascade\n\n'
  [ -z "$deco" ] || cat "$deco"
} >"$ini"
WAYFIRE_INI=$ini session_start "$content"
rm -f "$ini"

# Two windows: the focused one in front, an unfocused one behind it, so both title bar colours show.
if [ "$content" = light ]; then bg=f5f5f7 fg=1d1d1f; else bg=1e1e1e fg=f5f5f7; fi
mkdir -p "$HOME/.config/foot"
printf '[main]\nfont=monospace:size=10\n[colors-dark]\nbackground=%s\nforeground=%s\n' "$bg" "$fg" >"$HOME/.config/foot/foot.ini"
session_run foot --title 'base for talking to a bank – Notes' --window-size-pixels=900x420 sleep 120
session_wait_view 'Notes' 15
sleep 0.5
session_run foot --title 'asenso-send-nearby-flow – FigCraft' --window-size-pixels=900x420 sleep 120
session_wait_view 'FigCraft' 15
sleep "${SETTLE:-1.5}"

shots=$HOME/Pictures/Screenshots
autark-shot screen >"$LK_TMP/autark-shot.log" 2>&1 &
shot=$!
i=0
file=
while [ $i -lt 150 ]; do
  file=$(find "$shots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
  [ -z "$file" ] || break
  sleep 0.1
  i=$((i + 1))
done
sleep 0.2
kill "$shot" 2>/dev/null || true
[ -n "$file" ] || { echo "title-bars.sh: autark-shot saved nothing" >&2; KEEP=1; exit 1; }
mv "$file" "$out/$name.png"
echo "$out/$name.png"

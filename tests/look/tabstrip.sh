#!/bin/sh
# Drives autark-terminal's tab strip with a real pointer in a private headless desktop: drags a tab to another place,
# drags the empty strip to move the window, scrolls twelve tabs, uses the window's buttons, and shoots the title bar.
#
#   tests/look/tabstrip.sh [light|dark]      LOOK=frost for the other look
#
# Run `cargo build -p autark-terminal -p autark-shot` first (or set AUTARK_BIN). Same rules as session.sh: private HOME,
# bus and runtime dir, nothing from the desktop this runs on. SHOTS=folder keeps the pictures there.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: tabstrip.sh [light|dark]" >&2
  exit 2
  ;;
esac
[ -x "$AUTARK_BIN/autark-terminal" ] || {
  echo "tabstrip.sh: no $AUTARK_BIN/autark-terminal (cargo build -p autark-terminal)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
# The same shell on every machine, with a fixed name for its tab.
export SHELL=/bin/bash
printf 'PS1="$ "\n' >"$HOME/.bashrc"

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "tabstrip.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
  exit 1
}

keys() {
  wf key "$1"
  sleep 1
}

# tty FILE: the tty of the shell in front, by way of a file.
tty_of() {
  wf type "tty "
  wf key '<shift> KEY_DOT'
  wf type "$1"
  wf key KEY_ENTER
  i=0
  until [ -s "$HOME/$1" ]; do
    i=$((i + 1))
    [ $i -lt 100 ] || fail "the shell in front never wrote $1"
    sleep 0.1
  done
  cat "$HOME/$1"
}

# at FIELD: a number of the window's geometry.
at() {
  wf view org.autark.Terminal | python3 -I -c "import json, sys; print(json.load(sys.stdin)['geometry']['$1'])"
}

shot() {
  [ -z "${SHOTS:-}" ] || "$AUTARK_BIN/autark-shot" screen "$SHOTS/$1-${LOOK:-linen}-$mode.png" >/dev/null
}

session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
sleep 1
x=$(at x)
y=$(at y)
width=$(at width)
# The middle of the 38 px title bar.
bar=$((y + 19))

first=$(tty_of one)
keys '<ctrl> <shift> KEY_T'
second=$(tty_of two)
keys '<ctrl> <shift> KEY_T'
third=$(tty_of three)
shot three

# The first tab, dragged past the others, is the last.
wf drag $((x + 40)) $bar $((x + 420)) $bar
sleep 1
[ "$(at x)" = "$x" ] || fail "dragging a tab moved the window"
got=$(tty_of dragged)
[ "$got" = "$first" ] || fail "the dragged tab is not in front: $got, not $first"
keys '<alt> KEY_1'
got=$(tty_of place1)
[ "$got" = "$second" ] || fail "after the drag the first tab is $got, not $second"
keys '<alt> KEY_3'
got=$(tty_of place3)
[ "$got" = "$first" ] || fail "after the drag the third tab is $got, not $first"
# A press on a pill brings its tab up.
wf click $((x + 40)) $bar
sleep 1
got=$(tty_of pressed)
[ "$got" = "$second" ] || fail "a click on the first pill: typing at $got, not $second"

# The empty strip moves the window.
wf drag $((x + width - 220)) $bar $((x + width - 180)) $((bar + 60))
sleep 1
[ "$(at x)" != "$x" ] || [ "$(at y)" != "$y" ] || fail "dragging the empty strip did not move the window"

i=3
while [ $i -lt 12 ]; do
  wf key '<ctrl> <shift> KEY_T'
  sleep 0.4
  i=$((i + 1))
done
sleep 1
shot twelve
# With the strip full there is still bar to drag by.
x=$(at x)
y=$(at y)
width=$(at width)
bar=$((y + 19))
keys '<alt> KEY_1'
shot twelve-first

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "tabstrip.sh: ok ($mode)"

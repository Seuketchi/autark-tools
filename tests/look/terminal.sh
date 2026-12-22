#!/bin/sh
# Drives autark-terminal in a private headless desktop: opens it, types at its shell, and reads what the shell wrote to a
# file, so what is checked is what a shell really got, not a picture of it.
#
#   tests/look/terminal.sh [light|dark]
#
# It also opens a second tab, goes back and forth and closes it, and checks each time that the keys went to the shell
# in front (by its `tty`). Run `cargo build -p autark-terminal` first (or set AUTARK_BIN). Same rules as session.sh: private
# HOME, bus and runtime dir, nothing from the desktop this runs on. KEEP=1 keeps the folder with the app's log.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: terminal.sh [light|dark]" >&2
  exit 2
  ;;
esac
[ -x "$AUTARK_BIN/autark-terminal" ] || {
  echo "terminal.sh: no $AUTARK_BIN/autark-terminal (cargo build -p autark-terminal)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
# The same shell on every machine: the owner's may ask questions when it finds an empty HOME.
export SHELL=/bin/bash

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "terminal.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
  exit 1
}

# run COMMAND FILE: types "COMMAND >FILE" and Enter at the shell in front, then waits for FILE in $HOME, where the shell
# is, and prints what's in it.
run() {
  wf type "$1 "
  wf key '<shift> KEY_DOT'
  wf type "$2"
  wf key KEY_ENTER
  i=0
  until [ -s "$HOME/$2" ]; do
    i=$((i + 1))
    [ $i -lt 100 ] || fail "typed '$1' and the shell never wrote $2"
    sleep 0.1
  done
  cat "$HOME/$2"
}

# keys COMBO: presses a shortcut and gives the window a moment to act on it.
keys() {
  wf key "$1"
  sleep 1
}

session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
sleep 1

got=$(run 'expr 40 - 2' sum)
[ "$got" = 38 ] || fail "expr 40 - 2 wrote '$got'"
first=$(run tty tty-first)

keys '<ctrl> <shift> KEY_T'
second=$(run tty tty-second)
[ "$second" != "$first" ] || fail "Ctrl+Shift+T: still typing at $first"

# Switching tabs from the keyboard leaves the focus on the tab, so a click in the middle of the terminal (the screen is
# 1280x800 and the window is centred on it) gives it back before typing.
keys '<ctrl> KEY_PAGEUP'
wf click 640 400
got=$(run tty tty-back)
[ "$got" = "$first" ] || fail "Ctrl+PageUp: typing at $got, not $first"

keys '<alt> KEY_2'
wf click 640 400
got=$(run tty tty-two)
[ "$got" = "$second" ] || fail "Alt+2: typing at $got, not $second"

keys '<ctrl> <shift> KEY_W'
got=$(run tty tty-closed)
[ "$got" = "$first" ] || fail "Ctrl+Shift+W: typing at $got, not $first"

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "terminal.sh: ok ($mode)"

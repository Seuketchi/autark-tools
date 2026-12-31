#!/bin/sh
# Drives autark-terminal's split panes with real key presses in a private headless desktop, and reads what each pane's shell
# wrote to a file: its folder, its size and its tty.
#
#   tests/look/splits.sh [light|dark]
#
# Run `cargo build -p autark-terminal` first (or set AUTARK_BIN). Same rules as session.sh: private HOME, bus and runtime
# dir, nothing from the desktop this runs on. KEEP=1 keeps the folder with the app's log.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: splits.sh [light|dark]" >&2
  exit 2
  ;;
esac
[ -x "$AUTARK_BIN/autark-terminal" ] || {
  echo "splits.sh: no $AUTARK_BIN/autark-terminal (cargo build -p autark-terminal)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
# The same shell on every machine: the owner's may ask questions when it finds an empty HOME.
export SHELL=/bin/bash
mkdir -p "$HOME/a/b"

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "splits.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
  exit 1
}

# keys COMBO: presses a shortcut and gives the window a moment to act on it.
keys() {
  wf key "$1"
  sleep 1
}

# enter: Enter, then waits for $HOME/$1 and prints what's in it.
enter() {
  wf key KEY_ENTER
  i=0
  until [ -s "$HOME/$1" ]; do
    i=$((i + 1))
    [ $i -lt 100 ] || fail "the shell in front never wrote $1"
    sleep 0.1
  done
  cat "$HOME/$1"
}

# to FILE: types " >~/FILE", sends the line and prints what the shell wrote there.
to() {
  wf type " "
  wf key '<shift> KEY_DOT'
  wf type "~/$1"
  enter "$1"
}

# folder FILE: echo $PWD of the pane in front. size FILE: its "rows columns". terminal FILE: its tty.
folder() {
  wf type "echo "
  wf key '<shift> KEY_4'
  wf type PWD
  to "$1"
}
size() {
  wf type "stty size"
  to "$1"
}
terminal() {
  wf type tty
  to "$1"
}

# The programs on a pane's tty (as `tty` names it).
on() { ps -o comm= -t "${1#/dev/}" 2>/dev/null || true; }

# The windows there are: the terminal's, and the question's when one is up (GTK gives that one the program's name as app-id).
windows() { wf views | grep -c 'toplevel$' || true; }

session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
sleep 1

whole=$(size whole)

# Three panes: one, a second to its right, a third under that. Each starts in the folder of the pane it was split from.
wf type "cd a"
wf key KEY_ENTER
sleep 0.5
folder pwd1 >/dev/null
keys '<ctrl> <shift> KEY_D'
folder pwd2 >/dev/null
wf type "cd b"
wf key KEY_ENTER
sleep 0.5
keys '<ctrl> <shift> KEY_E'
folder pwd3 >/dev/null
[ "$(cat "$HOME/pwd1")" = "$HOME/a" ] || fail "the first pane is in $(cat "$HOME/pwd1")"
[ "$(cat "$HOME/pwd2")" = "$HOME/a" ] || fail "Ctrl+Shift+D: the new pane is in $(cat "$HOME/pwd2"), not $HOME/a"
[ "$(cat "$HOME/pwd3")" = "$HOME/a/b" ] || fail "Ctrl+Shift+E: the new pane is in $(cat "$HOME/pwd3"), not $HOME/a/b"

# Focus: up from the third is the second, left of that the first, right and down the third again.
third=$(terminal tty3)
size3=$(size size3)
keys '<ctrl> <alt> KEY_UP'
second=$(terminal tty2)
size2=$(size size2)
keys '<ctrl> <alt> KEY_LEFT'
first=$(terminal tty1)
size1=$(size size1)
[ "$first" != "$second" ] && [ "$second" != "$third" ] && [ "$first" != "$third" ] ||
  fail "Ctrl+Alt+arrows: the panes answered as $first, $second, $third"
keys '<ctrl> <alt> KEY_RIGHT'
keys '<ctrl> <alt> KEY_DOWN'
got=$(terminal tty-down)
[ "$got" = "$third" ] || fail "Ctrl+Alt+Right, Down: typing at $got, not $third"
# A click gives a pane the keys too (the screen is 1280x800 and the window is centred on it).
wf click 350 500
sleep 0.5
got=$(terminal tty-click-left)
[ "$got" = "$first" ] || fail "a click in the left pane: typing at $got, not $first"
wf click 900 600
sleep 0.5
got=$(terminal tty-click-right)
[ "$got" = "$third" ] || fail "a click in the bottom right pane: typing at $got, not $third"
echo "sizes (rows columns): whole $whole; left $size1, top right $size2, bottom right $size3"
[ "${size1% *}" = "${whole% *}" ] || fail "the left pane has ${size1% *} rows, the tab had ${whole% *}"
[ "${size2#* }" = "${size3#* }" ] || fail "the right column's widths differ"

# Resize: the third pane's top edge up, then its left edge left.
keys '<ctrl> <alt> <shift> KEY_UP'
taller=$(size size-taller)
[ "${taller% *}" -gt "${size3% *}" ] || fail "Ctrl+Alt+Shift+Up: $size3 became $taller"
keys '<ctrl> <alt> <shift> KEY_LEFT'
wider=$(size size-wider)
[ "${wider#* }" -gt "${taller#* }" ] || fail "Ctrl+Alt+Shift+Left: $taller became $wider"

# Zoom: the pane has the whole tab, and gives it back.
keys '<ctrl> <shift> KEY_ENTER'
zoomed=$(size size-zoomed)
[ "$zoomed" = "$whole" ] || fail "Ctrl+Shift+Enter: $zoomed, the tab is $whole"
keys '<ctrl> <shift> KEY_ENTER'
back=$(size size-back)
[ "$back" = "$wider" ] || fail "Ctrl+Shift+Enter again: $back, not $wider"
# Moving to another pane ends the zoom.
keys '<ctrl> <shift> KEY_ENTER'
keys '<ctrl> <alt> KEY_UP'
got=$(terminal tty-unzoomed)
[ "$got" = "$second" ] || fail "zoomed, Ctrl+Alt+Up: typing at $got, not $second"
keys '<ctrl> <alt> KEY_DOWN'
got=$(size size-after)
[ "$got" = "$wider" ] || fail "zoomed, Ctrl+Alt+Up and Down: $got, not $wider"

# Another tab and back, by keys alone: the pane that had the keyboard has it again.
keys '<ctrl> <shift> KEY_T'
keys '<ctrl> KEY_PAGEUP'
got=$(terminal tty-tabbed)
[ "$got" = "$third" ] || fail "Ctrl+PageUp: typing at $got, not $third"
keys '<ctrl> KEY_PAGEDOWN'
keys '<ctrl> <shift> KEY_W'
got=$(terminal tty-untabbed)
[ "$got" = "$third" ] || fail "Ctrl+Shift+W on the other tab: typing at $got, not $third"

# Closing a busy pane asks. Escape keeps it; Close ends it and its program, and the others stay.
wf type "sleep 300"
wf key KEY_ENTER
sleep 1
on "$third" | grep -qx sleep || fail "sleep is not running on $third"
before=$(windows)
keys '<ctrl> <shift> KEY_W'
[ "$(windows)" -gt "$before" ] || fail "Ctrl+Shift+W on a busy pane did not ask"
on "$third" | grep -qx sleep || fail "sleep ended before the answer"
keys KEY_ESC
[ "$(windows)" = "$before" ] || fail "Escape left the question up"
on "$third" | grep -qx sleep || fail "sleep ended although the answer was no"
keys '<ctrl> <shift> KEY_W'
keys KEY_TAB
keys KEY_SPACE
[ "$(windows)" = "$before" ] || fail "Close left the question up"
[ -z "$(on "$third")" ] || fail "the closed pane still runs $(on "$third")"
got=$(terminal tty-after)
[ "$got" = "$second" ] || fail "after closing the third pane: typing at $got, not $second"

# An idle pane closes without a question, and the last one has the tab's size again.
keys '<ctrl> <shift> KEY_W'
got=$(terminal tty-last)
[ "$got" = "$first" ] || fail "Ctrl+Shift+W: typing at $got, not $first"
last=$(size size-last)
[ "${last% *}" = "${whole% *}" ] || fail "one pane left: $last, the tab had $whole"

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "splits.sh: ok ($mode)"

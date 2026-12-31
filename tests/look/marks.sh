#!/bin/sh
# Drives autark-terminal's shell integration with real key presses in a private headless desktop: the output of `seq 100`,
# copied after the window has been made narrower, is pasted into a file and must be exactly those 100 lines.
#
#   tests/look/marks.sh [light|dark]
#
# Run `cargo build -p autark-terminal` first (or set AUTARK_BIN). Same rules as session.sh: private HOME, bus and runtime
# dir, nothing from the desktop this runs on. KEEP=1 keeps the folder with the app's log. SHOT=<program> is run with a name
# at the points worth looking at.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: marks.sh [light|dark]" >&2
  exit 2
  ;;
esac
[ -x "$AUTARK_BIN/autark-terminal" ] || {
  echo "marks.sh: no $AUTARK_BIN/autark-terminal (cargo build -p autark-terminal)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
# bash is the one shell this is run with: its rc is the test's own, in the private HOME.
export SHELL=/bin/bash
printf '%s\n' "PS1='$ '" >"$HOME/.bashrc"
cp "$HOME/.bashrc" "$LK_TMP/bashrc"

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "marks.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
  exit 1
}

# keys COMBO: presses a shortcut and gives the window a moment to act on it.
keys() {
  wf key "$1"
  sleep 1
}

# line TEXT: types TEXT and Enter, and gives the shell a moment.
line() {
  wf type "$1"
  keys KEY_ENTER
}

shot() { [ -z "${SHOT:-}" ] || "$SHOT" "$1-$mode"; }

session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
sleep 1

line false
line "sleep 6"
sleep 6
line "seq 100"
shot marks-run

# Narrower, so that what is on screen is wrapped anew.
wf place org.autark.Terminal 440 120 400 560
sleep 1
keys '<ctrl> <shift> <alt> KEY_C'
wf type "cat "
wf key '<shift> KEY_DOT'
line "~/out"
keys '<ctrl> <shift> KEY_V'
keys '<ctrl> KEY_D'
i=0
until [ -s "$HOME/out" ]; do
  i=$((i + 1))
  [ $i -lt 50 ] || fail "nothing was pasted: was anything copied?"
  sleep 0.1
done
seq 100 >"$LK_TMP/wanted"
cmp -s "$HOME/out" "$LK_TMP/wanted" ||
  fail "Ctrl+Shift+Alt+C copied $(wc -l <"$HOME/out") lines, starting $(head -n 3 "$HOME/out" | tr '\n' ' ')"

# Back through the prompts to the first ones, where the failed command and the long one have their marks.
for _ in 1 2 3 4; do keys '<ctrl> <shift> KEY_UP'; done
shot marks-jumped

# Nothing of the user's was written: the rc is as it was, and there are no others.
cmp -s "$HOME/.bashrc" "$LK_TMP/bashrc" || fail "~/.bashrc was changed"
[ ! -e "$HOME/.zshrc" ] && [ ! -e "$HOME/.profile" ] || fail "an rc file appeared"

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "marks.sh: ok ($mode)"

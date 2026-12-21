#!/bin/sh
# Checks that the Island keeps the keyboard where the person is typing (private tracker #54), on the look harness's
# private desktop (session.sh); it never touches the live session. Run: sh tests/look/test_island_keyboard.sh [light|dark]
# (after cargo build -p autark-bar; AUTARK_BIN is where autark-bar is, default target/debug). Needs foot.
#
#   1. A page opened by shortcut takes the keys (none reach the window behind).
#   2. Typing with the pointer off the card loses nothing, slowly or in the find field after a render.
#   3. After Escape the next key goes to the window behind.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
THEME_EXTRA='reduce_motion = true'
LK_SOURCE=$HERE/session.sh
export THEME_EXTRA LK_SOURCE
# shellcheck source=session.sh
. "$HERE/session.sh"
command -v foot >/dev/null || { echo "needs foot" >&2; exit 2; }

fails=0
fail() {
  echo "FAIL: $*"
  fails=$((fails + 1))
}
ok() { echo "ok: $*"; }
finish() {
  session_stop
  [ "$fails" = 0 ] || { echo "test_island_keyboard.sh: $fails failed"; exit 1; }
  echo "test_island_keyboard.sh: all passed"
}
trap 'finish' EXIT
trap 'exit 130' INT TERM
session_start "${1:-light}" || exit 1

wf() { python3 -I "$HERE/wf.py" "$@"; }
island() {
  call=$1
  shift
  gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method "org.autark.Island1.$call" "$@" 2>&1
}
pad=$XDG_STATE_HOME/autark/scratchpad.json
typed=$LK_TMP/typed.txt
: >"$typed"

# The window behind: what is typed into it lands in $typed, a line at a time.
foot --title behind sh -c "cat >'$typed'" >"$LK_TMP/foot.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
session_wait_view behind 10 || { fail "foot never came"; exit 1; }
session_run autark-bar
i=0
until gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
  --method org.freedesktop.DBus.NameHasOwner org.autark.Island1 2>/dev/null | grep -q true; do
  i=$((i + 1))
  [ $i -lt 150 ] || { fail "the Island never took org.autark.Island1"; exit 1; }
  sleep 0.1
done
wf click 640 600
sleep 2

# 1. By shortcut, the keys go to the card.
island Open scratchpad >/dev/null
sleep 1
wf type hello
sleep 0.5
# 2. The pointer comes onto the card and leaves it: the card waits to close, and keys keep it open.
wf move 640 60
sleep 0.5
wf move 640 600
for c in a b c d e f; do
  sleep 1
  wf type $c
done
# The find field keeps its keys over a render (the pointer on and off the card).
wf key "<ctrl> KEY_F"
sleep 0.5
wf type he
wf move 640 60
sleep 0.3
wf move 640 600
sleep 0.3
wf type xyz
sleep 0.3
wf key KEY_ESC
sleep 0.3
wf key KEY_ESC
sleep 1
grep -q 'helloabcdef' "$pad" && ok "typed with the pointer away: the pad has helloabcdef" ||
  fail "the pad lost keys: $(cat "$pad" 2>/dev/null)"
grep -q 'xyz' "$pad" && fail "the find field's keys went into the pad: $(cat "$pad")" || ok "the find field kept its keys"
# 3. Closed, the Island gives the keys back.
wf type q1
wf key KEY_ENTER
sleep 1
grep -q '^q1$' "$typed" && ok "after Escape the keys go to the window behind" || fail "the window behind got: $(cat "$typed")"
grep -q 'hello' "$typed" && fail "the window behind got the card's keys" || ok "nothing typed in the card reached the window behind"

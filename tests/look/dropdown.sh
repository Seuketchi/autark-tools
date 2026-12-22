#!/bin/sh
# Drives autark-terminal's drop-down with real keys and clicks in a private headless desktop, under the bar: the
# compositor's Super+` brings it down below the bar and puts it away, its shell is the same each time, the keys go back
# to the window that had them, a click outside puts it away, and a question it asks is not left under it.
#
#   tests/look/dropdown.sh [light|dark]      LOOK=frost for the other look
#
# Run `cargo build -p autark-terminal -p autark-bar -p autark-shot` first (or set AUTARK_BIN). Same rules as session.sh: private HOME,
# bus and runtime dir, nothing from the desktop this runs on. SHOTS=folder keeps the pictures there.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: dropdown.sh [light|dark]" >&2
  exit 2
  ;;
esac
for tool in autark-terminal autark-bar; do
  [ -x "$AUTARK_BIN/$tool" ] || {
    echo "dropdown.sh: no $AUTARK_BIN/$tool (cargo build -p $tool)" >&2
    exit 2
  }
done

# The harness's compositor answers no keys of its own; this one has the shipped file's Super+`.
ini=$(mktemp /tmp/lk-dropdown.XXXXXX)
cat >"$ini" <<EOF
[core]
plugins = place ipc ipc-rules stipc animate session-lock foreign-toplevel blur command
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = 1280x800@60000
position = 0,0

[blur]
blur_by_default = all

[command]
binding_drop = <super> KEY_GRAVE
command_drop = $AUTARK_BIN/autark-terminal --drop-down
EOF
export WAYFIRE_INI="$ini"

trap 'session_stop; rm -f "$ini"; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
export SHELL=/bin/bash
printf "PS1='$ '\n" >"$HOME/.bashrc"

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "dropdown.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
  wf views >&2
  [ -z "${SHOTS:-}" ] || [ -n "${failing:-}" ] || { failing=1; shot fail; }
  exit 1
}

keys() {
  wf key "$1"
  sleep 1
}

# shot NAME: the screen, in $SHOTS. autark-shot saves at once and then stays for its thumbnail: take the file, stop it.
shot() {
  [ -n "${SHOTS:-}" ] || return 0
  "$AUTARK_BIN/autark-shot" screen >"$LK_TMP/autark-shot.log" 2>&1 &
  shooting=$!
  i=0
  file=
  while [ -z "$file" ]; do
    i=$((i + 1))
    [ $i -lt 150 ] || fail "autark-shot saved nothing"
    sleep 0.1
    file=$(find "$HOME/Pictures/Screenshots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
  done
  sleep 0.2
  kill "$shooting" 2>/dev/null || true
  mv "$file" "$SHOTS/$1-${LOOK:-linen}-$mode.png"
}

is_down() { wf views | grep -q '^autark-terminal-drop'; }

# geometry APP: the top and the height of that app's view.
geometry() {
  wf view "$1" | python3 -I -c 'import json, sys; g = json.load(sys.stdin)["geometry"]; print(int(g["y"]), int(g["height"]))'
}

# Waits for the drop-down to be down or away, then for the keys to have gone with it.
await() {
  i=0
  while :; do
    case $1 in
    down) is_down && break ;;
    away) is_down || break ;;
    esac
    i=$((i + 1))
    [ $i -lt 100 ] || fail "the drop-down is not $1 ($2)"
    sleep 0.1
  done
  sleep 2
}

# who FILE: types a line that notes the pid of whichever shell has the keys in $HOME/FILE.
who() {
  wf type "echo "
  wf key '<shift> KEY_4' '<shift> KEY_4' KEY_SPACE '<shift> KEY_DOT' '<shift> KEY_DOT' KEY_SPACE
  wf type "~/$1"
  wf key KEY_ENTER
  sleep 1
}

pids() { sort -u "$HOME/$1" 2>/dev/null; }
count() { wc -l 2>/dev/null <"$HOME/$1" || echo 0; }

session_run autark-bar
session_wait_view autark-bar || fail "no bar"
bar=$(geometry autark-bar | cut -d' ' -f2)

# A window to come back to.
session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
sleep 4
who window
[ "$(count window)" = 1 ] || fail "the window's shell did not get the keys"

for round in 1 2 3; do
  keys '<super> KEY_GRAVE'
  await down "round $round"
  who drop
  [ "$(count drop)" = "$round" ] || fail "round $round: the drop-down did not get the keys"
  if [ "$round" = 1 ]; then
    shot down
    # Below the bar, 45% of the 800 high; and what catches a click outside starts where it does.
    [ "$(geometry autark-terminal-drop)" = "$bar 360" ] || fail "not below the bar: $(geometry autark-terminal-drop)"
    [ "$(geometry autark-outside)" = "$bar $((800 - bar))" ] || fail "outside clicks: $(geometry autark-outside)"
  fi
  keys '<super> KEY_GRAVE'
  await away "round $round"
  who window
  [ "$(count window)" = $((round + 1)) ] || fail "round $round: the keys did not go back to the window"
done
[ "$(pids drop | wc -l)" = 1 ] || fail "the drop-down's shell changed: $(pids drop)"
[ "$(pids window | wc -l)" = 1 ] || fail "typing for the window reached another shell"
[ "$(pids window)" != "$(pids drop)" ] || fail "the window and the drop-down have one shell"

# The command does what the key does; a click by its lower edge is its own, and one just below puts it away.
session_run autark-terminal --drop-down
await down "by command"
wf click 640 $((bar + 360 - 5))
sleep 1
is_down || fail "a click inside by the lower edge put it away"
wf click 640 $((bar + 360 + 5))
await away "after a click outside"
who window
[ "$(count window)" = 5 ] || fail "after the click outside the keys did not go back to the window"

# A question about a running program is up where it can be read and answered, and the drop-down comes back over it all.
keys '<super> KEY_GRAVE'
await down "for the question"
wf type "sleep 600"
wf key KEY_ENTER
sleep 1
keys '<ctrl> <shift> KEY_W'
sleep 1
shot question
keys KEY_ESC
is_down || fail "cancelling the question put the drop-down away"
keys '<ctrl> KEY_C'
who drop
[ "$(count drop)" = 4 ] && [ "$(pids drop | wc -l)" = 1 ] ||
  fail "after the question the drop-down did not get the keys back"
wf click 640 700
await away "after the question"

# Its right-click menu hangs below the drop-down's edge and still answers there: New tab, which has a shell of its own.
keys '<super> KEY_GRAVE'
await down "for the menu"
wf click 640 300 BTN_RIGHT
sleep 1
wf click 683 496
sleep 2
who menu
[ -n "$(pids menu)" ] && [ "$(pids menu)" != "$(pids drop)" ] || fail "the menu below the drop-down's edge did not answer"
keys '<ctrl> <shift> KEY_W'
wf click 640 700
await away "after the menu"

# A new window from the drop-down is not left under it. (A second tab first, for the picture of the tabs.)
keys '<super> KEY_GRAVE'
await down "for a new window"
keys '<ctrl> <shift> KEY_T'
shot tabs
keys '<ctrl> <shift> KEY_W'
keys '<ctrl> <shift> KEY_N'
await away "for the new window"

# Its last shell ending ends it, and the next time makes another.
keys '<super> KEY_GRAVE'
await down "to exit"
wf type exit
wf key KEY_ENTER
await away "after exit"
keys '<super> KEY_GRAVE'
await down "anew"
who anew
[ -n "$(pids anew)" ] && [ "$(pids anew)" != "$(pids drop)" ] || fail "no new shell after exit"
shot anew

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "dropdown.sh: ok (${LOOK:-linen} $mode)"

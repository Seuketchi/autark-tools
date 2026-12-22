#!/bin/sh
# Drives autark-terminal's find bar with real keys in a private headless desktop, and shoots it: the bar at the pane's top
# right, the matches tinted, the count, and a bad regex said.
#
#   tests/look/find.sh [light|dark]      LOOK=frost for the other look
#
# Run `cargo build -p autark-terminal -p autark-shot` first (or set AUTARK_BIN). Same rules as session.sh: private HOME,
# bus and runtime dir, nothing from the desktop this runs on. SHOTS=folder keeps the pictures there.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

mode=${1:-light}
case $mode in light | dark) ;; *)
  echo "usage: find.sh [light|dark]" >&2
  exit 2
  ;;
esac
[ -x "$AUTARK_BIN/autark-terminal" ] || {
  echo "find.sh: no $AUTARK_BIN/autark-terminal (cargo build -p autark-terminal)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
export SHELL=/bin/bash
# Something to find: in plain lines, beside wide characters, and across a wrap.
cat >"$HOME/.bashrc" <<'EOF'
PS1='$ '
echo 'a needle in the haystack'
echo '漢字漢字 Needle 漢字'
for i in $(seq 40); do echo "line $i of hay"; done
printf '%0.sx' $(seq 104); echo 'needle past the edge'
echo 'the last needle'
EOF

wf() { python3 -I "$here/wf.py" "$@"; }

fail() {
  echo "find.sh: FAIL: $*" >&2
  sed -n '1,20p' "$LK_TMP/autark-terminal.log" >&2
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

session_run autark-terminal "$HOME"
session_wait_view org.autark.Terminal || fail "no window"
# Listed is not yet taking keys, and on a busy machine a Ctrl+Shift+F sent too soon is lost: what follows would be typed
# into the shell.
sleep 4

keys '<ctrl> <shift> KEY_F'
wf type needle
sleep 1
shot find
keys KEY_ENTER
shot find-next
# Tab to the .* toggle and on again, then a pattern that does not compile: the bar says what is wrong with it.
keys KEY_TAB
keys KEY_TAB
keys KEY_SPACE
keys '<shift> KEY_TAB'
keys '<shift> KEY_TAB'
keys '<ctrl> KEY_A'
wf type needle
keys '<shift> KEY_9' # "(", which wf.py cannot type
shot find-bad
# Escape closes the bar from its toggles as it does from the field.
keys KEY_TAB
keys KEY_ESC
# The keys are the shell's again, and nothing typed in the bar reached it.
wf type "tty "
wf key '<shift> KEY_DOT'
wf type after
wf key KEY_ENTER
sleep 1
grep -q /dev/pts "$HOME/after" 2>/dev/null || fail "after Escape the shell did not get what was typed"

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "find.sh: ok (${LOOK:-linen} $mode)"

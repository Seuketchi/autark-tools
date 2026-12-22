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

# The harness's compositor moves and maximizes no window; this one does, for the drag and the window buttons.
ini=$(mktemp /tmp/lk-tabstrip.XXXXXX)
cat >"$ini" <<EOF
[core]
plugins = place ipc ipc-rules stipc move grid wm-actions foreign-toplevel
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = 1280x800@60000
position = 0,0
EOF
export WAYFIRE_INI="$ini"

trap 'session_stop; rm -f "$ini"; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start "$mode"
# The same shell on every machine, naming its tab the same everywhere.
export SHELL=/bin/bash
cat >"$HOME/.bashrc" <<'EOF'
PS1='$ '
PROMPT_COMMAND='printf "\033]0;~/src/autark\007"'
EOF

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

# field EXPRESSION: something of the window as Wayfire has it, `v` being the view.
field() {
  wf view org.autark.Terminal | python3 -I -c "import json, sys; v = json.load(sys.stdin); print($1)"
}
# at FIELD: a number of the window's geometry.
at() {
  field "int(v['geometry']['$1'])"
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
sleep 1
x=$(at x)
y=$(at y)
width=$(at width)
# The middle of the 38 px title bar, and how far in the strip starts: Frost's window dots come before it.
bar=$((y + 19))
off=0
[ "${LOOK:-linen}" != frost ] || off=86

first=$(tty_of one)
keys '<ctrl> <shift> KEY_T'
second=$(tty_of two)
keys '<ctrl> <shift> KEY_T'
third=$(tty_of three)
shot three

# The first tab, dragged past the others, is the last.
wf drag $((x + off + 40)) $bar $((x + off + 420)) $bar
sleep 1
[ "$(at x) $(at y)" = "$x $y" ] || fail "dragging a tab moved the window"
got=$(tty_of dragged)
[ "$got" = "$first" ] || fail "the dragged tab is not in front: $got, not $first"
keys '<alt> KEY_1'
got=$(tty_of place1)
[ "$got" = "$second" ] || fail "after the drag the first tab is $got, not $second"
keys '<alt> KEY_2'
got=$(tty_of place2)
[ "$got" = "$third" ] || fail "after the drag the second tab is $got, not $third"
keys '<alt> KEY_3'
got=$(tty_of place3)
[ "$got" = "$first" ] || fail "after the drag the third tab is $got, not $first"
# A press on a pill brings its tab up.
wf click $((x + off + 40)) $bar
sleep 1
got=$(tty_of pressed)
[ "$got" = "$second" ] || fail "a click on the first pill: typing at $got, not $second"

# The empty strip moves the window.
wf drag $((x + width - 220)) $bar $((x + width - 190)) $((bar + 40))
sleep 1
[ "$(at x) $(at y)" != "$x $y" ] || fail "dragging the empty strip did not move the window"

i=3
while [ $i -lt 12 ]; do
  wf key '<ctrl> <shift> KEY_T'
  sleep 0.4
  i=$((i + 1))
done
sleep 1
shot twelve
keys '<alt> KEY_1'
shot twelve-first
# Held at the strip's end, a dragged tab goes on past what was in sight, to the last place.
held=$(tty_of held)
x=$(at x)
y=$(at y)
width=$(at width)
edge=$((x + width - 170))
[ "$off" = 0 ] || edge=$((x + width - 72))
wf move $((x + off + 40)) $((y + 19))
wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "press"}' >/dev/null
i=0
while [ $i -lt 40 ]; do
  wf move $((edge + i % 2 * 4)) $((y + 19))
  sleep 0.05
  i=$((i + 1))
done
wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "release"}' >/dev/null
sleep 1
keys '<ctrl> KEY_PAGEDOWN'
got=$(tty_of after-last)
[ "$got" = "$held" ] || fail "dragged to the strip's end, the tab is not the last: typing at $got, not $held"

# With the strip full there is still bar to drag by: just before the window buttons (Frost has them at the other end).
x=$(at x)
y=$(at y)
end=$((x + width - 130))
[ "$off" = 0 ] || end=$((x + width - 16))
wf drag $end $((y + 19)) $((end - 30)) $((y + 59))
sleep 1
[ "$(at x) $(at y)" != "$x $y" ] || fail "with twelve tabs, nothing left to drag the window by"

# A held tab's shell that ends mid-drag takes the tab with it, and the drag goes on to nothing, quietly.
x=$(at x)
y=$(at y)
keys '<alt> KEY_1'
gone=$(tty_of leaving)
wf move $((x + off + 40)) $((y + 19))
wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "press"}' >/dev/null
wf type exit
wf key KEY_ENTER
sleep 1
wf move $((x + off + 200)) $((y + 19))
sleep 0.2
wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "release"}' >/dev/null
sleep 1
got=$(tty_of left)
[ "$got" != "$gone" ] || fail "the held tab's shell did not end"

# The window's buttons: maximize and back, minimize, close.
button() {
  x=$(at x)
  y=$(at y)
  width=$(at width)
  case ${LOOK:-linen}-$1 in
  linen-minimize) wf click $((x + width - 94)) $((y + 19)) ;;
  linen-maximize) wf click $((x + width - 58)) $((y + 19)) ;;
  linen-close) wf click $((x + width - 22)) $((y + 19)) ;;
  frost-close) wf click $((x + 24)) $((y + 19)) ;;
  frost-minimize) wf click $((x + 50)) $((y + 19)) ;;
  frost-maximize) wf click $((x + 76)) $((y + 19)) ;;
  esac
  sleep 1
}
small=$(at width)
button maximize
[ "$(at width)" = 1280 ] || fail "maximize: the window is $(at width) wide"
shot maximized
button maximize
[ "$(at width)" = "$small" ] || fail "maximize again: the window is $(at width) wide, not $small"
button minimize
[ "$(field "v['minimized']")" = True ] || fail "minimize did not"
wf call wm-actions/set-minimized "{\"view_id\": $(field "v['id']"), \"state\": false}" >/dev/null
sleep 1
# Eleven shells and nothing running in them: close asks nothing.
button close
[ "$(wf views | grep -c 'toplevel$' || true)" = 0 ] || fail "close left a window up"

! grep -q CRITICAL "$LK_TMP/autark-terminal.log" || fail "GTK logged a CRITICAL"
echo "tabstrip.sh: ok (${LOOK:-linen} $mode)"

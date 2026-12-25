#!/bin/sh
# Checks the Island with Reduce motion on, on the look harness's private desktop (session.sh); it never touches the live
# session. Run: sh tests/look/test_island.sh [light|dark]  (after cargo build --release -p autark-bar --example fake_mpris
# --example fake_fullscreen; AUTARK_BIN is where autark-bar is, default target/release).
#
#   1. A page opened, closed and opened again, by shortcut (org.autark.Island1) and by a click and Escape, leaves the bar
#      running and its shortcuts working. With motion off the notch settles at once, inside the render that moved it.
#   2. Downloads and Files, open and left alone, cost (next to) no CPU.
#   3. With a song playing the closed capsule holds still and the wave steps in the strip, whose button acts; while the
#      launcher is open (a stand-in asks for quiet) nothing comes out; covered by a full-screen window, the Island sends
#      no frames.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
: "${AUTARK_BIN:=$ROOT/target/release}"
FAKES=$AUTARK_BIN/examples
THEME_EXTRA='reduce_motion = true'
LK_SOURCE=$HERE/session.sh
export AUTARK_BIN THEME_EXTRA LK_SOURCE
for f in "$AUTARK_BIN/autark-bar" "$FAKES/fake_mpris" "$FAKES/fake_fullscreen"; do
  [ -x "$f" ] || { echo "missing $f (build it first)" >&2; exit 2; }
done
# shellcheck source=session.sh
. "$HERE/session.sh"

fails=0
fail() {
  echo "FAIL: $*"
  fails=$((fails + 1))
}
ok() { echo "ok: $*"; }
finish() {
  session_stop
  [ -z "$LK_LEFT" ] || { echo "test_island.sh: left running: $LK_LEFT" >&2; exit 1; }
  [ "$fails" = 0 ] || { echo "test_island.sh: $fails failed"; exit 1; }
  echo "test_island.sh: all passed"
}
trap 'finish' EXIT
trap 'exit 130' INT TERM
session_start "${1:-light}" || exit 1

# A few downloads and a shelf, all still: nothing on disk changes while the pages are open.
mkdir -p "$HOME/Downloads"
for name in "Quarterly report.pdf" notes.txt cat.png; do head -c 4096 /dev/zero >"$HOME/Downloads/$name"; done
mkdir -p "$XDG_STATE_HOME/autark"
printf '{"next_id":3,"items":[{"id":1,"pinned":true,"added":1,"content":{"kind":"text","text":"A note"}},%s]}\n' \
  '{"id":2,"pinned":false,"added":2,"content":{"kind":"link","url":"https://example.com/"}}' >"$XDG_STATE_HOME/autark/shelf.json"

log=$LK_TMP/autark-bar.log
wf() { python3 -I "$HERE/wf.py" "$@"; }
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
hz=$(getconf CLK_TCK)
alive() { kill -0 "$bar" 2>/dev/null; }
island() {
  call=$1
  shift
  gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method "org.autark.Island1.$call" "$@" 2>&1
}
# The bar's CPU in ms per second over 4 s.
cpu() {
  b0=$(ticks "$bar")
  sleep 4
  echo $((($(ticks "$bar") - b0) * 1000 / hz / 4))
}
# The commits of the Island's own layer surface over 4 s.
island_commits() {
  isl=$(grep 'get_layer_surface' "$log" | grep '"autark-island"' | head -1 | sed 's/.*\(wl_surface#[0-9]*\), .*"autark-island".*/\1/')
  n0=$(wc -l <"$log")
  sleep 4
  sed -n "$((n0 + 1)),\$p" "$log" | grep -c "$isl\.commit"
}

# A bar of its own for each part, so that one that ended does not take the next part with it.
bar=
start_bar() {
  [ -z "$bar" ] || { kill "$bar" 2>/dev/null; wait "$bar" 2>/dev/null; }
  WAYLAND_DEBUG=1
  export WAYLAND_DEBUG
  session_run autark-bar
  unset WAYLAND_DEBUG
  bar=$!
  i=0
  until gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner org.autark.Island1 2>/dev/null | grep -q true; do
    i=$((i + 1))
    [ $i -lt 150 ] || { fail "the Island never took org.autark.Island1"; exit 1; }
    sleep 0.1
  done
  wf move 640 600
  sleep 2
}

start_bar

# 1. Open, close, open again, by shortcut and then by a click and Escape.
for round in 1 2 3; do
  out=$(island Open files) || fail "shortcut open, round $round: $out"
  sleep 0.7
  out=$(island Close) || fail "shortcut close, round $round: $out"
  sleep 0.7
done
alive && ok "open, close, open by shortcut: the bar runs" || fail "open, close, open by shortcut: the bar ended ($(tail -3 "$log" | grep -v '^\[' | tail -1))"
for round in 1 2 3; do
  wf click 640 12
  sleep 0.7
  wf key KEY_ESC
  sleep 0.7
done
alive && ok "click, Escape, click: the bar runs" || fail "click, Escape, click: the bar ended"
out=$(island Open downloads) && ok "shortcuts still answer" || fail "shortcuts are dead: $out"
island Close >/dev/null
sleep 1

# 2. Each page open and left alone.
start_bar
for page in downloads files; do
  island Open $page >/dev/null
  sleep 2
  ms=$(cpu)
  alive && [ "$ms" -le 20 ] && ok "$page open: autark-bar ${ms} ms/s" || fail "$page open: autark-bar ${ms} ms/s (want at most 20)"
  island Close >/dev/null
  sleep 1
done

# 3. A song plays: nothing moves at rest, the wave steps at 4 Hz with the pointer on the Island, and then a full-screen
# window covers the screen.
start_bar
"$FAKES/fake_mpris" --private-bus >"$LK_TMP/fake_mpris.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
sleep 3
n=$(island_commits)
[ "$n" = 0 ] && ok "playing, at rest: no frames from the Island" || fail "playing, at rest: the Island sent $n frames in 4 s"
wf move 640 12
sleep 2
n=$(island_commits)
[ "$n" -ge 4 ] && ok "playing, pointer on the Island: the wave sends $n frames in 4 s" ||
  fail "playing, pointer on the Island: the wave sent $n frames in 4 s (want at least 4)"
# The strip's button acts and is not taken for a click on the Island: Skip asks the player for the next song.
dbus-monitor --session "type='method_call',interface='org.mpris.MediaPlayer2.Player',member='Next'" >"$LK_TMP/next.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
sleep 1
wf click 794 16
sleep 1
grep -q 'member=Next' "$LK_TMP/next.log" && ok "Skip in the strip: the player is asked for the next song" ||
  fail "Skip in the strip: the player got no Next call"
# While the launcher is open nothing comes out of the Island, and the quiet ends with a caller that left the bus.
cat >"$LK_TMP/quiet.py" <<'PY'
# Stands for an open launcher: asks the Island for quiet and stays on the bus until it is stopped.
import os, socket, struct, time

kind, _, rest = os.environ["DBUS_SESSION_BUS_ADDRESS"].partition(":")
keys = dict(pair.split("=", 1) for pair in rest.split(","))
bus = socket.socket(socket.AF_UNIX)
bus.connect(keys.get("path") or "\0" + keys["abstract"])
bus.sendall(b"\0AUTH EXTERNAL " + str(os.getuid()).encode().hex().encode() + b"\r\n")
bus.recv(256)
bus.sendall(b"BEGIN\r\n")


def call(serial, dest, path, member, signature="", body=b""):
    head = bytearray()
    fields = [(1, "o", path), (2, "s", dest), (3, "s", member), (6, "s", dest)]
    for code, kind, value in fields + ([(8, "g", signature)] if signature else []):
        head += bytes(-len(head) % 8) + bytes([code, 1]) + kind.encode() + b"\0"
        head += bytes([len(value)]) if kind == "g" else struct.pack("<I", len(value))
        head += value.encode() + b"\0"
    message = struct.pack("<cBBBIII", b"l", 1, 0, 1, len(body), serial, len(head)) + head
    bus.sendall(message + bytes(-len(message) % 8) + body)
    bus.recv(4096)


call(1, "org.freedesktop.DBus", "/org/freedesktop/DBus", "Hello")
call(2, "org.autark.Island1", "/org/autark/Island", "Quiet", "b", struct.pack("<I", 1))
time.sleep(600)
PY
wf move 640 600
sleep 2
python3 -I "$LK_TMP/quiet.py" >"$LK_TMP/quiet.log" 2>&1 &
launcher=$!
LK_PIDS="$LK_PIDS $launcher"
sleep 2
island Open files >/dev/null
wf move 640 12
n=$(island_commits)
[ "$n" = 0 ] && ok "launcher open: a shortcut and the pointer bring nothing out" ||
  fail "launcher open: the Island sent $n frames in 4 s"
kill "$launcher"
wf move 640 600
sleep 2
{ sleep 1; island Open files >/dev/null; } &
n=$(island_commits)
wait $!
[ "$n" -ge 1 ] && ok "launcher gone: a shortcut opens the card again" || fail "launcher gone: the Island stayed quiet"
island Close >/dev/null
sleep 1
"$FAKES/fake_fullscreen" --private-bus >"$LK_TMP/fake_fullscreen.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
session_wait_view "Fake full screen" 10 || fail "the full-screen window never came"
wf move 640 600
sleep 3
n=$(island_commits)
[ "$n" = 0 ] && ok "covered: no frames from the Island" || fail "covered: the Island sent $n frames in 4 s"
alive || fail "the bar ended"

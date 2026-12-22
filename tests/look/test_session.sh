#!/bin/sh
# Checks that a harness session leaves nothing behind. Run: sh tests/look/test_session.sh
#
# A session is a private bus, a Wayfire and the tools started in it, and some of those start others: the bus
# starts a service when a name on it is asked for (autark-ai is one), and that process outlives the tool that
# asked, and the bus. This starts the three kinds, a tool, one that escapes its parent and one the bus
# starts, and checks that session_stop ends all of them. It fails if any process still has the session's
# XDG_RUNTIME_DIR afterwards, which is how session.sh finds what belongs to it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

fail() {
  echo "test_session.sh: FAIL: $*" >&2
  exit 1
}

# Nothing is listed, and so nothing is killed, for a session folder that is not a /tmp/lk.* one.
for folder in "" / /tmp /home/ada "$HOME" "/tmp/lk."; do
  LK_TMP=$folder
  [ -z "$(session_members)" ] || fail "session_members listed processes for '$folder'"
done
LK_TMP=

# The render node is picked by driver: the first Intel or AMD one of a made-up /sys/class/drm, never NVIDIA's.
fake=$(mktemp -d /tmp/lk-drm.XXXXXX)
trap 'rm -rf "$fake"' EXIT INT TERM
fake_node() { # <tree> <node> <driver>
  mkdir -p "$fake/$1/$2/device" "$fake/drivers/$3"
  ln -s "$fake/drivers/$3" "$fake/$1/$2/device/driver"
}
picks() { # <tree> <node, or nothing when there is none to pick>
  got=$(lk_render_node "$fake/$1") || got=
  [ "$got" = "${2:+/dev/dri/$2}" ] || fail "lk_render_node, tree '$1': expected '${2:-nothing}', got '$got'"
}
fake_node amd renderD128 nvidia
fake_node amd renderD129 amdgpu
fake_node two renderD128 xe
fake_node two renderD129 i915
fake_node nvidia renderD128 nvidia
picks amd renderD129
picks two renderD128
picks nvidia
picks empty
rm -rf "$fake"

trap session_stop EXIT INT TERM
session_start light
run=$XDG_RUNTIME_DIR
tmp=$LK_TMP

# 1. A tool, as shoot.sh starts them.
session_run sleep 300
# 2. One that leaves its parent behind: it is not in LK_PIDS and its parent is gone.
session_run sh -c 'setsid sleep 301 </dev/null >/dev/null 2>&1 &'
# 3. One the bus starts: a service file in the session's data folder, and a call to its name.
services=$XDG_DATA_HOME/dbus-1/services
mkdir -p "$services"
printf '[D-BUS Service]\nName=org.autark.LookProbe\nExec=/bin/sleep 302\n' >"$services/org.autark.LookProbe.service"
gdbus call --session --timeout 1 --dest org.autark.LookProbe --object-path /org/autark/LookProbe \
  --method org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1 || true

# Each of the three must be among the session's members before it is stopped.
i=0
until [ "$(set -- $(session_members); echo $#)" -ge 5 ] || [ $i -ge 50 ]; do
  sleep 0.1
  i=$((i + 1))
done
# Only what carries the session's runtime dir counts: other work on this machine may run a `sleep 300` too.
tagged() {
  for pid in $(pgrep -f "^(/bin/)?sleep $1\$" || true); do
    ! tr '\0' '\n' <"/proc/$pid/environ" 2>/dev/null | grep -qxF "XDG_RUNTIME_DIR=$run" || echo "$pid"
  done
}
for n in 300 301 302; do
  [ -n "$(tagged $n)" ] || fail "'sleep $n' never started in the session"
done

session_stop
[ -z "$LK_LEFT" ] || fail "still running after session_stop: $LK_LEFT"
for n in 300 301 302; do
  [ -z "$(tagged $n)" ] || fail "'sleep $n' outlived the session"
done
left=$(env -u XDG_RUNTIME_DIR grep -lzxF "XDG_RUNTIME_DIR=$run" /proc/[0-9]*/environ 2>/dev/null || true)
[ -z "$left" ] || fail "processes with the session's runtime dir remain: $left"
[ ! -e "$tmp" ] || fail "$tmp was not removed"
trap - EXIT INT TERM
echo "test_session.sh: ok, nothing outlived the session"

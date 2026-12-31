#!/bin/sh
# Checks that the bar, the launcher, the switcher and the dock are layer surfaces and not plain windows, in a private
# headless desktop. They are plain windows when libwayland-client is linked before gtk4-layer-shell, which one crate's
# features can bring about for all of a workspace build, so run it on one:
#
#   cargo build --release --workspace
#   sh tests/look/test_layer_surfaces.sh      AUTARK_BIN is where the binaries are (default target/release)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
: "${AUTARK_BIN:=$here/../../target/release}"
# shellcheck disable=SC2034 # session.sh reads it
LK_SOURCE=$0
# shellcheck source=session.sh
. "$here/session.sh"
trap session_stop EXIT
trap 'exit 130' INT TERM

fails=0
for tool in autark-bar autark-launcher autark-switcher autark-dock; do
  [ -x "$AUTARK_BIN/$tool" ] || { echo "missing $AUTARK_BIN/$tool (build it first)" >&2; exit 2; }
  if readelf -d "$AUTARK_BIN/$tool" | grep -o 'lib[a-z0-9-]*\(wayland-client\|layer-shell\)' | head -n 1 | grep -q wayland; then
    echo "FAIL $tool: libwayland-client is linked before gtk4-layer-shell"
    fails=$((fails + 1))
  fi
done
session_start dark
for tool in autark-bar autark-launcher autark-dock; do
  session_run "$tool"
  session_wait_view "$tool" 15
done
sleep 1
python3 -I "$here/wf.py" views >"$LK_TMP/views"
for tool in autark-bar autark-launcher autark-dock; do
  # A layer surface goes by its namespace, a plain window by its app ID, org.autark.*.
  if grep -q "^$tool	layer-shell" "$LK_TMP/views"; then
    echo "ok   $tool: a layer surface"
  else
    echo "FAIL $tool: a plain window"
    fails=$((fails + 1))
  fi
done
[ "$fails" -eq 0 ]

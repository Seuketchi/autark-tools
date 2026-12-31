#!/bin/sh
# Checks the harness's variables and compare.sh's local reference. Run: sh tests/look/test_harness.sh
#
# SIZE is the output's size, BLUR_INI a [blur] section that stands in for the harness's own (data/wayfire/blur.ini is
# the one Autark ships), and compare.sh --ref puts a local picture beside ours. Needs wayfire, dbus-daemon, python3,
# ffmpeg, ffprobe and a GPU render node; nothing has to be built.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

fail() {
  echo "test_harness.sh: FAIL: $*" >&2
  exit 1
}

work=$(mktemp -d /tmp/lk-harness.XXXXXX)
trap 'session_stop; rm -rf "$work"' EXIT INT TERM

# The output's width and height, as Wayfire has them. (Its IPC socket comes a moment after the Wayland one.)
output_size() {
  i=0
  until reply=$(python3 -I "$here/wf.py" call window-rules/list-outputs 2>/dev/null); do
    i=$((i + 1))
    [ $i -lt 100 ] || return 1
    sleep 0.1
  done
  echo "$reply" |
    python3 -I -c 'import json, sys; g = json.load(sys.stdin)[0]["geometry"]; print("%dx%d" % (g["width"], g["height"]))'
}

# 1. With nothing set: 1280x800 and the harness's own rule, which blurs everything.
unset SIZE BLUR_INI BLUR WAYFIRE_INI
session_start light
[ "$(output_size)" = 1280x800 ] || fail "the default output is $(output_size), not 1280x800"
grep -qx 'blur_by_default = all' "$LK_TMP/wayfire.ini" || fail "the default [blur] is not the harness's own"
session_stop

# 2. SIZE and BLUR_INI.
printf '[blur]\nblur_by_default = app_id is "org.autark.Probe"\nmethod = kawase\n' >"$work/blur.ini"
SIZE=1440x900 BLUR_INI=$work/blur.ini
session_start light
[ "$(output_size)" = 1440x900 ] || fail "SIZE=1440x900 gave $(output_size)"
grep -qx 'blur_by_default = app_id is "org.autark.Probe"' "$LK_TMP/wayfire.ini" || fail "BLUR_INI's rule is not in wayfire.ini"
[ "$(grep -c '^\[blur\]' "$LK_TMP/wayfire.ini")" = 1 ] || fail "BLUR_INI did not replace the generated [blur]"
! grep -q 'blur_by_default = all' "$LK_TMP/wayfire.ini" || fail "the harness's own rule is still there beside BLUR_INI's"
session_stop

# 3. A mistake in either stops the session before anything is started.
refused() {
  if session_start light 2>"$work/err"; then fail "session_start took $1"; fi
  [ -z "${LK_TMP:-}" ] || fail "session_start started something for $1"
}
SIZE=1440 BLUR_INI=
refused "SIZE=1440"
SIZE='' BLUR_INI=$work/missing.ini
refused "a BLUR_INI that is not there"
printf 'blur_by_default = all\n' >"$work/no-section.ini"
BLUR_INI=$work/no-section.ini
refused "a BLUR_INI with no [blur] section"
unset SIZE BLUR_INI

# 4. compare.sh --ref: a local picture on the left, ours on the right, with no surface named and no network.
python3 -I "$here/measure.py" stripes "$work/ref.png" --width 640 --height 400
python3 -I "$here/measure.py" stripes "$work/harness-ours.png" --width 320 --height 400
made=$(AUTARK_LOOK_CACHE="$work/cache" "$here/compare.sh" --ref "$work/ref.png" --ours "$work/harness-ours.png") ||
  fail "compare.sh --ref failed"
[ "$made" = "$here/out/compare-harness-ours.png" ] || fail "compare.sh --ref wrote '$made'"
size=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=s=x:p=0 "$made")
rm -f "$made"
# Both at 800 tall: 1280 and 640 wide.
[ "$size" = 1920x800 ] || fail "compare.sh --ref made a $size picture, not 1920x800"
if "$here/compare.sh" --ref "$work/missing.png" --ours "$work/harness-ours.png" >/dev/null 2>&1; then
  fail "compare.sh took a --ref that is not there"
fi

echo "test_harness.sh: ok"

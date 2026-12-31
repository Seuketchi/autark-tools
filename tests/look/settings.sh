#!/bin/sh
# Shots and GTK tests of Settings on a fake laptop, inside bubblewrap. Nothing of the real system is inside: no
# network, a private session and system D-Bus on which nothing is started by itself, a fake HOME, a /dev with the GPU's
# render node and no other device of the laptop's, and /sys and /etc read-only with the preps' fake trees laid over them.
#
#   tests/look/settings.sh <name> <pane> [light|dark]   writes tests/look/out/<name>.png: the Settings window on <pane>
#   tests/look/settings.sh test <filter>                runs autark-settings' tests that match, ignored ones too
#   tests/look/settings.sh selftest                     checks the sandbox itself
#
# Environment (see session.sh for LOOK, THEME_EXTRA, BLUR, BLUR_INI and KEEP):
#   SIZE=960x700      the window, and the screen under it, in logical pixels (default 960x700, as the design's frames)
#   TALL=944          a taller window of the same width, for a -whole frame
#   SCALE=2           device pixels to a logical one (default 2, as the design's PNGs: 960x700 comes out 1920x1400)
#   FAKES='x base'    stand-ins on the private buses (examples/fake_settings_<name>, or fake_<name>; a word after a dash is
#                     its argument). A shot's default is the pane's own and then base, those that are built; a test's none.
#   STEPS='click:600,120;sleep:1;type:ab;key:KEY_ENTER'   input once the window is up, in window pixels (see shoot.sh)
#   SETTLE=2          seconds to wait before the shot
#   AUTARK_BIN=...    the built binaries (default $CARGO_TARGET_DIR/debug, or target/debug)
#   KEEP=1            keep the sandbox's folder with the logs, and say where it is
#
# A shot needs (see tests/look/README.md): cargo build -p autark-settings -p autark-wallpaper -p autark-shot, and
# cargo build -p autark-settings --examples. A test run builds the tests itself. Needs bwrap, wayfire, dbus-daemon,
# python3 and a GPU render node.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
: "${CARGO_TARGET_DIR:=$repo/target}"
: "${AUTARK_BIN:=$CARGO_TARGET_DIR/debug}"
# The sandbox is given folders by their whole paths.
case $CARGO_TARGET_DIR in /*) ;; *) CARGO_TARGET_DIR=$PWD/$CARGO_TARGET_DIR ;; esac
case $AUTARK_BIN in /*) ;; *) AUTARK_BIN=$PWD/$AUTARK_BIN ;; esac

. "$here/sandbox.sh"

# The Storage pane names each disk by the first place it is mounted: keep the one the repository is on short.
sandbox_more() {
  arg --ro-bind "$repo" /home/ada
}

run_preps() {
  prep_base
  page=$(echo "$1" | tr - _)
  [ -z "$page" ] || [ ! -f "$here/prep/settings-$page.sh" ] || sh "$here/prep/settings-$page.sh"
  prep_done
}

start_fakes() {
  for fake in $1; do
    base=${fake%%-*}
    extra=
    [ "$base" = "$fake" ] || extra=${fake#*-}
    # Its helper is on the session bus, where Settings looks only when told to.
    [ "$base" != vpn ] || export AUTARK_VPN_BUS=session
    bin=$AUTARK_BIN/examples/fake_settings_$base
    [ -x "$bin" ] || bin=$AUTARK_BIN/examples/fake_$base
    [ -x "$bin" ] || die "no fake '$base' (cargo build -p autark-settings --examples)"
    # shellcheck disable=SC2086 # the argument is one word or none
    "$bin" --private-bus $extra >"$LK_TMP/fake_$base.log" 2>&1 &
    pid=$!
    LK_PIDS="$LK_PIDS $pid"
    # One at a time, so that the first to ask for a name has it: the pane's own fake, before base.
    sleep 0.5
    kill -0 "$pid" 2>/dev/null || die "fake '$base' stopped: $(cat "$LK_TMP/fake_$base.log")"
  done
}

# The window's size in logical pixels, as "W H".
window_size() {
  size=${SIZE:-960x700}
  echo "${size%x*} ${TALL:-${size#*x}}"
}

shoot() {
  inside
  pane=$1
  mode=$2
  scale=${SCALE:-2}
  size=$(window_size)
  width=${size% *}
  height=${size#* }
  if [ -n "${FAKES+set}" ]; then
    fakes=$FAKES
  else
    fakes=
    for name in "$(echo "$pane" | tr - _)" base; do
      [ ! -x "$AUTARK_BIN/examples/fake_settings_$name" ] || fakes="$fakes $name"
    done
  fi
  # The screen is exactly the window: the shot is the window over the wallpaper, as the design's frames are.
  export SIZE="$((width * scale))x$((height * scale))" SCALE="$scale"
  start_session "$mode"
  start_fakes "$fakes"
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || die "the wallpaper never showed up: $(cat "$LK_TMP/autark-wallpaper.log")"
  session_run autark-settings "$pane"
  settings=${LK_PIDS##* }
  session_wait_view org.autark.Settings 15 || die "Settings never showed up: $(cat "$LK_TMP/autark-settings.log")"
  place_window org.autark.Settings 0 0 "$width" "$height"
  run_steps "${STEPS:-}"
  sleep "${SETTLE:-2}"
  kill -0 "$settings" 2>/dev/null || die "Settings stopped: $(cat "$LK_TMP/autark-settings.log")"
  take_shot
}

# run_tests FILTER EXE...: each matching test in a process of its own (GTK starts once in one) with a fresh HOME.
run_tests() {
  inside
  filter=$1
  shift
  # Mesa writes its shader cache into HOME from threads of its own, at any moment: rm then finds the folder not empty.
  export MESA_SHADER_CACHE_DISABLE=true
  start_session light
  start_fakes "${FAKES:-}"
  export GDK_BACKEND=wayland
  cp -a /tmp/home /tmp/pristine
  ran=0
  failed=
  for exe in "$@"; do
    for name in $("$exe" --list --include-ignored "$filter" | sed -n 's/: test$//p'); do
      rm -rf /tmp/home
      cp -a /tmp/pristine /tmp/home
      ran=$((ran + 1))
      (cd "$repo/crates/autark-settings" &&
        CARGO_MANIFEST_DIR=$PWD timeout 300 "$exe" --exact "$name" --include-ignored --test-threads=1) || failed="$failed $name"
    done
  done
  [ $ran -gt 0 ] || die "no test matches '$filter'"
  [ -z "$failed" ] || die "failed, of $ran:$failed"
  echo "settings.sh: $ran passed"
}

# What only this sandbox holds: the stand-ins of Settings. Runs inside it, a desktop up, after the common checks.
probe_more() {
  fake=$AUTARK_BIN/examples/fake_settings_base
  [ -x "$fake" ] || no "build the fakes first: cargo build -p autark-settings --examples"
  refused timeout 5 "$fake"
  refused DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket timeout 5 "$fake" --private-bus
  refused -u DBUS_SYSTEM_BUS_ADDRESS timeout 5 "$fake" --private-bus
  start_fakes base
  gdbus call --system --dest org.bluez --object-path / --method org.freedesktop.DBus.ObjectManager.GetManagedObjects |
    grep -q 'Fernway Headphones' || no "the fake headphones are not on the system bus"
}

shot() {
  name=$1
  pane=$2
  mode=${3:-light}
  case $mode in light | dark) ;; *) die "the mode is light or dark, not '$mode'" ;; esac
  case $name in */*) die "a shot's name has no slash" ;; esac
  for bin in autark-settings autark-wallpaper autark-shot; do
    [ -x "$AUTARK_BIN/$bin" ] || die "no $AUTARK_BIN/$bin (cargo build -p autark-settings -p autark-wallpaper -p autark-shot)"
  done
  find_node
  new_stage
  prepare "$pane"
  if ! box "$stage" sh "$here/settings.sh" __shot "$pane" "$mode"; then
    KEEP=1
    die "no shot; the logs are in $stage/logs"
  fi
  mkdir -p "$here/out"
  cp "$stage/shot.png" "$here/out/$name.png"
  echo "$here/out/$name.png"
}

tests() {
  find_node
  new_stage
  # The test binaries, built out here (the sandbox has no network and no cargo).
  CARGO_TARGET_DIR=$CARGO_TARGET_DIR CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2} nice -n 19 cargo test \
    --manifest-path "$repo/Cargo.toml" -p autark-settings --locked --no-run --message-format=json-render-diagnostics \
    >"$stage/build.json"
  exes=$(python3 -I -c '
import json, sys
for line in open(sys.argv[1]):
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message["profile"]["test"] and message["executable"]:
        print(message["executable"])
' "$stage/build.json")
  [ -n "$exes" ] || die "cargo built no test binary"
  # The tests are under here, whatever AUTARK_BIN says for shots.
  AUTARK_BIN=$CARGO_TARGET_DIR/debug
  prepare ""
  # shellcheck disable=SC2086 # one path to a word
  box "$stage" sh "$here/settings.sh" __tests "$1" $exes
}

case ${1:-} in
  __prep) run_preps "$2" ;;
  __shot) shoot "$2" "$3" ;;
  __tests)
    shift
    run_tests "$@"
    ;;
  __probe) probe "$2" ;;
  __probe_runtime) probe_runtime ;;
  selftest) selftest ;;
  test)
    [ $# = 2 ] || die "usage: settings.sh test <filter>"
    tests "$2"
    ;;
  "" | -h | --help) sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" ;;
  *)
    [ $# -ge 2 ] || die "usage: settings.sh <name> <pane> [light|dark]"
    shot "$@"
    ;;
esac

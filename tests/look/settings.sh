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

die() {
  echo "settings.sh: $*" >&2
  exit 1
}

# guard ROOT: names what of the real system's shows under ROOT, and fails if anything does. Any socket under the
# folders bound or laid here is taken for the real system's, and so is a runtime folder, /run/user.
guard() {
  seen=
  for way in "$1/run/dbus/system_bus_socket" "$1/dev/rfkill" "$1"/dev/hidraw* "$1/dev/input" "$1/dev/uinput"; do
    [ ! -e "$way" ] || seen="$seen $way"
  done
  [ ! -e "$1/run/user" ] || seen="$seen $1/run/user"
  # A socket answers through a read-only bind too. One is enough to stop, and to name.
  seen="$seen$(find "$1/run" "$1/var" "$1/etc" "$1/sys" -type s -printf ' %p' -quit 2>/dev/null)"
  [ -z "$seen" ] && return 0
  echo "settings.sh: visible where nothing of the real system may be:$seen" >&2
  return 1
}

# Everything that runs inside starts here: it refuses to go on outside the sandbox.
inside() {
  guard "" || exit 1
  [ -d /tmp/stage ] || die "not in the sandbox"
}

# Arguments for bwrap, NUL-separated, for its --args.
arg() {
  printf '%s\0' "$@"
}

# merge FAKE REAL: bwrap arguments that lay the folder FAKE over REAL, which the sandbox already has read-only. A file
# takes the real one's place; a folder is merged with the real one, unless $replace names it. Where FAKE has something the
# real folder lacks, or a link, the folder is rebuilt on a tmpfs: what it had, and what is new. A link stays a link:
# given to bwrap to bind, it would be followed out here.
merge() (
  fake=$1
  real=$2
  new=
  for entry in "$fake"/* "$fake"/.[!.]*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    at=$real/${entry##*/}
    { [ ! -L "$entry" ] && [ -e "$at" ] && [ ! -L "$at" ]; } || new=1
  done
  if [ -n "$new" ]; then
    arg --tmpfs "$real"
    for at in "$real"/* "$real"/.[!.]*; do
      mine=$fake/${at##*/}
      if [ ! -e "$mine" ] && [ ! -L "$mine" ]; then
        if [ -L "$at" ]; then
          arg --symlink "$(readlink "$at")" "$at"
        elif [ -r "$at" ]; then
          # What can't be read is left out.
          arg --ro-bind "$at" "$at"
        fi
      elif [ ! -L "$mine" ] && [ -d "$mine" ] && [ ! -L "$at" ] && [ -d "$at" ] && ! replaced "$at"; then
        # A folder the fake's is merged into. What else the fake has is laid below.
        arg --ro-bind "$at" "$at"
      fi
    done
  fi
  for entry in "$fake"/* "$fake"/.[!.]*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    at=$real/${entry##*/}
    if [ -L "$entry" ]; then
      arg --symlink "$(readlink "$entry")" "$at"
    elif [ -d "$entry" ] && [ -d "$at" ] && [ ! -L "$at" ] && ! replaced "$at"; then
      merge "$entry" "$at"
    else
      arg --ro-bind "$entry" "$at"
    fi
  done
  [ -z "$new" ] || arg --remount-ro "$real"
)

# lay FAKE AT: bwrap arguments that put what the folder FAKE holds at AT, on the sandbox's own empty tmpfs. The real
# folder of that name is never looked at.
lay() (
  for entry in "$1"/* "$1"/.[!.]*; do
    at=$2/${entry##*/}
    if [ -L "$entry" ]; then
      arg --symlink "$(readlink "$entry")" "$at"
    elif [ -d "$entry" ]; then
      arg --dir "$at"
      lay "$entry" "$at"
    elif [ -e "$entry" ]; then
      arg --ro-bind "$entry" "$at"
    fi
  done
)

replaced() {
  grep -qxF "$1" "$replace" 2>/dev/null
}

# The arguments of the sandbox whose /tmp/stage is $1. The fake trees in its root/ are laid over the real ones.
sandbox_args() {
  replace=$1/root/.replace
  arg --unshare-all --die-with-parent --new-session --clearenv --hostname fake-laptop
  arg --ro-bind /usr /usr
  for dir in /bin /sbin /lib /lib64; do
    if [ -L "$dir" ]; then
      arg --symlink "$(readlink "$dir")" "$dir"
    elif [ -d "$dir" ]; then
      arg --ro-bind "$dir" "$dir"
    fi
  done
  arg --proc /proc --dev /dev --dev-bind "$node" "$node"
  arg --ro-bind /sys /sys --ro-bind /etc /etc
  arg --tmpfs /tmp --tmpfs /run --tmpfs /var --symlink ../run /var/run
  arg --ro-bind-try /var/cache/fontconfig /var/cache/fontconfig
  # Nothing is started by name: not the desktop's keyring, on the private buses or on a test's own.
  for dir in /usr/share/dbus-1/services /usr/share/dbus-1/system-services /usr/local/share/dbus-1; do
    [ ! -d "$dir" ] || arg --tmpfs "$dir"
  done
  # The Storage pane names each disk by the first place it is mounted: keep the one the repository is on short.
  arg --ro-bind "$repo" /home/ada
  arg --ro-bind "$repo" "$repo"
  [ ! -d "$AUTARK_BIN" ] || arg --ro-bind "$AUTARK_BIN" "$AUTARK_BIN"
  arg --bind "$1" /tmp/stage
  # Only these hold fake files. /sys and /etc are the real ones, merged; /run and /var are empty, and stay ignorant of
  # the real ones, whose sockets would come along.
  for top in "$1"/root/*; do
    [ -e "$top" ] || [ -L "$top" ] || continue
    under=${top##*/}
    [ ! -L "$top" ] || die "a fake tree's top folder is a link: /$under"
    case $under in
      etc | sys) merge "$top" "/$under" ;;
      run | var) lay "$top" "/$under" ;;
      *) die "fake files go under /etc, /sys, /run or /var, not /$under" ;;
    esac
  done
  arg --setenv PATH "/tmp/stage/bin:$AUTARK_BIN:/usr/bin:/usr/sbin"
  arg --setenv HOME /tmp/home --setenv USER ada --setenv LOGNAME ada --setenv SHELL /bin/sh
  arg --setenv LANG "${LANG:-C.UTF-8}" --setenv XDG_DATA_DIRS /usr/local/share:/usr/share --setenv GTK_USE_PORTAL 0
  arg --setenv AUTARK_BIN "$AUTARK_BIN" --setenv WLR_RENDER_DRM_DEVICE "$node"
  for var in LOOK THEME_EXTRA BLUR BLUR_INI SIZE TALL SCALE FAKES STEPS SETTLE; do
    eval "value=\${$var-}; given=\${$var+1}"
    # shellcheck disable=SC2154 # set by the eval
    [ -z "$given" ] || arg --setenv "$var" "$value"
  done
  arg --chdir "$repo"
}

# box STAGE COMMAND...: COMMAND in that sandbox.
box() {
  box_stage=$1
  shift
  sandbox_args "$box_stage" >"$box_stage/args"
  bwrap --args 9 -- "$@" 9<"$box_stage/args"
}

new_stage() {
  stage=$(mktemp -d /tmp/lk-settings.XXXXXX)
  mkdir -p "$stage/home" "$stage/root" "$stage/bin" "$stage/logs"
  trap finish EXIT
  trap 'exit 130' INT TERM
}

finish() {
  if [ "${KEEP:-0}" = 1 ]; then
    echo "kept $stage" >&2
  else
    rm -rf "$stage"
  fi
}

# prepare PANE: runs the preps, which write the fake HOME, the fake trees and the stub commands, in a sandbox of their own.
prepare() {
  mkdir -p "$stage/prep/home" "$stage/prep/root" "$stage/prep/bin"
  box "$stage/prep" sh "$here/settings.sh" __prep "$1"
  rm -rf "${stage:?}/home" "${stage:?}/root" "${stage:?}/bin"
  mv "$stage/prep/home" "$stage/prep/root" "$stage/prep/bin" "$stage/"
}

run_preps() {
  inside
  mkdir -p /tmp/home
  export FAKE_ROOT=/tmp/stage/root FAKE_BIN=/tmp/stage/bin XDG_CONFIG_HOME=/tmp/home/.config
  export XDG_DATA_HOME=/tmp/home/.local/share XDG_STATE_HOME=/tmp/home/.local/state
  # /tmp/home is what the run will see, so a path a prep writes into a file holds there.
  sh "$here/prep/settings-base.sh"
  page=$(echo "$1" | tr - _)
  [ -z "$page" ] || [ ! -f "$here/prep/settings-$page.sh" ] || sh "$here/prep/settings-$page.sh"
  cp -a /tmp/home/. /tmp/stage/home/
}

# The private desktop, with a private system bus, around the fake HOME.
start_session() {
  mkdir -p /tmp/home
  cp -a /tmp/stage/home/. /tmp/home/
  cat >/tmp/bus.conf <<'EOF'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
  export LK_HOME=/tmp/home LK_BUS_CONFIG=/tmp/bus.conf LK_SYSTEM_BUS=1
  # shellcheck disable=SC2034 # read by session.sh
  LK_SOURCE=$here/settings.sh
  . "$here/session.sh"
  trap 'cp "$LK_TMP"/*.log /tmp/stage/logs/ 2>/dev/null || true; session_stop' EXIT
  session_start "$1"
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

wf() { python3 -I "$here/wf.py" "$@"; }

# The window's size in logical pixels, as "W H".
window_size() {
  size=${SIZE:-960x700}
  echo "${size%x*} ${TALL:-${size#*x}}"
}

# Whether the window is at X Y W H.
placed() {
  wf view org.autark.Settings | python3 -I -c '
import json, sys
geometry = json.load(sys.stdin)["geometry"]
sys.exit([geometry[k] for k in ("x", "y", "width", "height")] != [int(v) for v in sys.argv[1:]])
' "$@"
}

# Puts the window at X Y W H. The app answers a new size a moment later, and Wayfire may move it as it does: so it is
# asked again until it has stayed there for that long. A click sent before then would miss.
place_window() {
  i=0
  while :; do
    wf place org.autark.Settings "$@"
    sleep 0.5
    ! placed "$@" || break
    i=$((i + 1))
    [ $i -lt 10 ] || die "the window would not take $*: $(wf view org.autark.Settings)"
  done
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
  place_window 0 0 "$width" "$height"
  if [ -n "${STEPS:-}" ]; then
    oldifs=$IFS
    IFS=';'
    for step in $STEPS; do
      IFS=$oldifs
      arg=${step#*:}
      case $step in
        click:*) wf click "${arg%,*}" "${arg#*,}" ;;
        rclick:*) wf click "${arg%,*}" "${arg#*,}" BTN_RIGHT ;;
        move:*) wf move "${arg%,*}" "${arg#*,}" ;;
        type:*) wf type "$arg" ;;
        key:*) wf key "$arg" ;;
        sleep:*) sleep "$arg" ;;
        *) die "unknown step '$step'" ;;
      esac
      IFS=';'
    done
    IFS=$oldifs
  fi
  sleep "${SETTLE:-2}"
  kill -0 "$settings" 2>/dev/null || die "Settings stopped: $(cat "$LK_TMP/autark-settings.log")"
  # autark-shot saves the file at once and then stays for its thumbnail: take the file; the session ends it.
  session_run autark-shot screen
  i=0
  file=
  while [ $i -lt 150 ]; do
    file=$(find /tmp/home/Pictures/Screenshots -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
    [ -z "$file" ] || break
    sleep 0.1
    i=$((i + 1))
  done
  [ -n "$file" ] || die "autark-shot saved nothing: $(cat "$LK_TMP/autark-shot.log")"
  sleep 0.2
  cp "$file" /tmp/stage/shot.png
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

# What a sandbox built by box must hold. Runs inside it, on the base prep's fake laptop and the selftest's files.
probe() {
  inside
  no() { die "probe: $*"; }
  [ "$(sed -n '3,$s/:.*//p' /proc/net/dev | tr -d ' ')" = lo ] || no "a network card is up"
  [ "$(cat /proc/sys/kernel/hostname)" = fake-laptop ] || no "the real host name"
  # Only the folders on the way to the repository and the binaries are there.
  for path in .ssh .config .claude .gnupg .local/state .local/share/keyrings; do
    [ ! -e "$1/$path" ] || no "the real HOME shows: $path"
  done
  [ -L /etc/lk-home ] && [ ! -e /etc/lk-home/.local/state ] || no "a fake link was followed out of the sandbox"
  [ -L /etc/fstab ] && [ "$(cat /etc/fstab)" = 00000000000000000000000000000000 ] || no "a fake link did not take a file's place"
  holds=$(cd /run && find . -mindepth 1 | sort)
  [ "$holds" = "$(printf './lk-dir\n./lk-dir/probe\n./lk-link')" ] || no "/run holds more than the fake: $holds"
  [ "$(cat /run/lk-link)" = probe ] || no "a fake link in /run is not a link"
  # ./cache is there only when the real fontconfig cache is, which is bound on purpose.
  holds=$(cd /var && find . -mindepth 1 -not -path ./cache -not -path './cache/fontconfig*' | sort)
  [ "$holds" = "$(printf './lib\n./lib/lk-probe\n./run')" ] || no "/var holds more than the fake: $holds"
  [ "$(cat /etc/lk-probe)" = probe ] || no "a new file in /etc is missing"
  [ -e /etc/fstab ] && [ -e /etc/group ] || no "merging lost what /etc had"
  [ "$(cat /etc/machine-id)" = 00000000000000000000000000000000 ] || no "the real machine id"
  [ "$(ls /sys/class/power_supply)" = "$(printf 'AC\nBAT0')" ] || no "the real batteries: $(ls /sys/class/power_supply)"
  [ -z "$(ls /sys/class/net)" ] || no "the real network cards in /sys"
  for path in /etc/lk-new /etc/lk-probe /sys/class/power_supply/x "$repo/lk-probe"; do
    ! (: >"$path") 2>/dev/null || no "$path can be written"
  done
  [ "$(command -v networkctl)" = /tmp/stage/bin/networkctl ] || no "the stub networkctl is not first"
  ! sudo -n true 2>/dev/null || no "sudo works"
  start_session light
  case $DBUS_SYSTEM_BUS_ADDRESS in unix:path=/tmp/*) ;; *) no "the system bus is $DBUS_SYSTEM_BUS_ADDRESS" ;; esac
  for bus in session system; do
    names=$(gdbus call --$bus --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
      --method org.freedesktop.DBus.ListActivatableNames)
    [ "$names" = "(['org.freedesktop.DBus'],)" ] || no "the $bus bus can start services: $names"
  done
  fake=$AUTARK_BIN/examples/fake_settings_base
  [ -x "$fake" ] || no "build the fakes first: cargo build -p autark-settings --examples"
  refused() {
    status=0
    env "$@" >/dev/null 2>&1 || status=$?
    [ $status = 2 ] || no "not refused (exit $status): $*"
  }
  refused timeout 5 "$fake"
  refused DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket timeout 5 "$fake" --private-bus
  refused -u DBUS_SYSTEM_BUS_ADDRESS timeout 5 "$fake" --private-bus
  start_fakes base
  gdbus call --system --dest org.bluez --object-path / --method org.freedesktop.DBus.ObjectManager.GetManagedObjects |
    grep -q 'Fernway Headphones' || no "the fake headphones are not on the system bus"
}

# What a sandbox with a fake file in the runtime folder holds. Runs inside it, and starts nothing.
probe_runtime() {
  [ -d /tmp/stage ] || die "not in the sandbox"
  holds=$(cd /run/user && find . -mindepth 1 | sort)
  uid=$(id -u)
  [ "$holds" = "$(printf './%s\n./%s/lk-probe' "$uid" "$uid")" ] || die "probe: /run/user holds more than the fake: $holds"
  ! guard "" 2>/dev/null || die "probe: the guard let /run/user through"
}

# The render node, found out here: the sandbox gets that one device.
find_node() {
  command -v bwrap >/dev/null || die "bwrap is not installed"
  . "$here/session.sh"
  node=${WLR_RENDER_DRM_DEVICE:-$(lk_render_node)} || node=/dev/dri/renderD128
  case $node in /dev/dri/renderD*) number=${node#/dev/dri/renderD} ;; *) number= ;; esac
  case $number in "" | *[!0-9]*) die "not a render node (/dev/dri/renderD<n>): $node" ;; esac
  [ -e "$node" ] || die "no render node at $node"
}

selftest() {
  fake=$(mktemp -d /tmp/lk-guard.XXXXXX)
  trap 'rm -rf "$fake"' EXIT INT TERM
  guard "$fake" || die "selftest: the guard refused an empty root"
  for path in run/dbus/system_bus_socket dev/rfkill dev/hidraw0 dev/input dev/uinput; do
    mkdir -p "$fake/$path.d/${path%/*}"
    : >"$fake/$path.d/$path"
    ! guard "$fake/$path.d" 2>/dev/null || die "selftest: the guard let /$path through"
  done
  # A socket is a way out, read-only or not; so is anything in a runtime folder, which holds little else.
  for path in run/x.sock var/lib/x.sock etc/x/x.sock sys/x.sock; do
    mkdir -p "$fake/socket.d/${path%/*}"
    python3 -I -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$fake/socket.d/$path"
    ! guard "$fake/socket.d" 2>/dev/null || die "selftest: the guard let a socket at /$path through"
    rm -rf "$fake/socket.d"
  done
  mkdir -p "$fake/runtime.d/run/user/1000"
  ! guard "$fake/runtime.d" 2>/dev/null || die "selftest: the guard let /run/user through"
  rm -rf "$fake"

  # Only a render node is taken for one: it is bound into the sandbox whole, devices and all.
  for path in /dev/null /dev/rfkill /dev/dri/renderD /dev/dri/renderD128/../../input /dev/dri/card0; do
    ! (WLR_RENDER_DRM_DEVICE=$path && find_node) 2>/dev/null || die "selftest: $path was taken for the render node"
  done

  find_node
  new_stage
  prepare ""

  # Fake files go under /etc, /sys, /run and /var only, and none of the four can be a link to elsewhere.
  for top in dev home proc tmp usr; do
    mkdir -p "$stage/bad/root/$top"
    : >"$stage/bad/root/$top/lk-probe"
    ! (sandbox_args "$stage/bad") >/dev/null 2>&1 || die "selftest: a fake tree over /$top was taken"
    rm -rf "$stage/bad"
  done
  mkdir -p "$stage/bad/root"
  ln -s /etc "$stage/bad/root/etc"
  ! (sandbox_args "$stage/bad") >/dev/null 2>&1 || die "selftest: a fake tree that is a link was taken"
  rm -rf "$stage/bad"

  echo probe >"$stage/root/etc/lk-probe"
  # A link in a fake tree is a link inside too: bwrap would follow it out here and bind the real thing.
  ln -s "$HOME" "$stage/root/etc/lk-home"
  ln -sf machine-id "$stage/root/etc/fstab"
  # /run and /var hold the fake files and nothing of the real folders.
  mkdir -p "$stage/root/run/lk-dir" "$stage/root/var/lib"
  echo probe >"$stage/root/run/lk-dir/probe"
  ln -s lk-dir/probe "$stage/root/run/lk-link"
  echo probe >"$stage/root/var/lib/lk-probe"
  box "$stage" sh "$here/settings.sh" __probe "$HOME"
  # A fake file in the runtime folder brings none of the real one's sockets along, and no desktop starts over it.
  mkdir -p "$stage/root/run/user/$(id -u)"
  echo probe >"$stage/root/run/user/$(id -u)/lk-probe"
  box "$stage" sh "$here/settings.sh" __probe_runtime
  echo "settings.sh: selftest ok"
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

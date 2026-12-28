#!/bin/sh
# A private desktop to run Autark tools in: its own session bus, its own HOME, a headless Wayfire.
# Sourced by shoot.sh, and fit for any script that needs the same:
#
#   . "$(dirname "$0")/session.sh"
#   session_start            # sets LK_TMP, and exports HOME, XDG_*, DBUS_SESSION_BUS_ADDRESS and WAYLAND_DISPLAY
#   session_run autark-bar   # starts a tool in it, from $AUTARK_BIN, logging to $LK_TMP/<name>.log
#   ...
#   session_stop             # also run on exit: ends everything the session started, or its bus did, and removes
#                            # $LK_TMP; anything that will not end is reported and left in LK_LEFT
#
# Autark's tools are single-instance on D-Bus, so without a private bus of its own they would hand off to the
# real session's copies and exit; and a Wayland socket path is limited to 108 bytes, so the runtime dir is a short
# path under /tmp.
#
# Environment:
#   AUTARK_BIN     where the autark-* binaries are (default <repo>/target/debug)
#   LOOK           linen or frost: written to theme.toml as `look`
#   THEME_EXTRA    more lines for theme.toml
#   WAYFIRE_INI    a wayfire.ini to use instead of the generated one
#   SIZE           the output's size, WxH (default 1280x800)
#   BLUR_INI       a file with a [blur] section to use instead of the generated one, such as data/wayfire/blur.ini
#                  (the generated one blurs everything). Neither SIZE nor BLUR_INI is read when WAYFIRE_INI is set.
#   BLUR           0 to leave the blur plugin out
#   WLR_RENDER_DRM_DEVICE  the GPU's render node (default: the first one an Intel or AMD GPU drives, which is printed)
#   KEEP           1 to leave $LK_TMP (the logs, the screenshots) behind and print where it is
#   SCALE          the output's scale (default 1); SIZE stays in device pixels
#   LK_HOME        the session's HOME, instead of one under $LK_TMP (it is not removed with the session)
#   LK_BUS_CONFIG  a dbus-daemon config for the private buses, instead of the standard session one
#   LK_SYSTEM_BUS  1 for a second private bus, as DBUS_SYSTEM_BUS_ADDRESS
# The last four are what tests/look/settings.sh uses in its sandbox.
# Needs wayfire, dbus-daemon and python3.

LK_HERE=$(cd "$(dirname "${LK_SOURCE:-$0}")" && pwd)
LK_REPO=$(cd "$LK_HERE" && git rev-parse --show-toplevel 2>/dev/null || echo "$LK_HERE/../..")
: "${AUTARK_BIN:=$LK_REPO/target/debug}"
LK_PIDS=
LK_LEFT=

# lk_render_node [SYSFS]: the first render node an Intel or AMD driver has. The headless Wayfire fails on NVIDIA's,
# and which GPU gets which number can change from one boot to the next.
lk_render_node() {
  for lk_node in "${1:-/sys/class/drm}"/renderD*; do
    lk_driver=$(readlink -f "$lk_node/device/driver" 2>/dev/null) || continue
    case ${lk_driver##*/} in i915 | xe | amdgpu)
      echo "/dev/dri/${lk_node##*/}"
      return 0
      ;;
    esac
  done
  return 1
}

session_start() {
  # $1: the theme, light or dark.
  theme=${1:-light}
  # Checked before anything is started, so that a mistake leaves nothing to clean up.
  case ${SIZE:-1280x800} in
    *[!0-9x]* | *x*x* | x* | *x) lk_size_bad=1 ;;
    *x*) lk_size_bad= ;;
    *) lk_size_bad=1 ;;
  esac
  [ -z "$lk_size_bad" ] || {
    echo "session.sh: SIZE is WxH, such as 1440x900, not '$SIZE'" >&2
    return 1
  }
  [ -z "${BLUR_INI:-}" ] || grep -qs '^\[blur\]' "$BLUR_INI" || {
    echo "session.sh: BLUR_INI ($BLUR_INI) is not a file with a [blur] section" >&2
    return 1
  }
  LK_TMP=$(mktemp -d /tmp/lk.XXXXXX)
  lk_home=${LK_HOME:-$LK_TMP/home}
  mkdir -p "$LK_TMP/run" "$lk_home/.config/autark" "$lk_home/Pictures"
  chmod 700 "$LK_TMP/run"
  {
    printf 'theme = "%s"\n' "$theme"
    [ -z "${LOOK:-}" ] || printf 'look = "%s"\n' "$LOOK"
    [ -z "${THEME_EXTRA:-}" ] || printf '%s\n' "$THEME_EXTRA"
  } >"$lk_home/.config/autark/theme.toml"

  export XDG_RUNTIME_DIR="$LK_TMP/run" HOME="$lk_home" XDG_CONFIG_HOME="$lk_home/.config"
  export XDG_DATA_HOME="$lk_home/.local/share" XDG_CACHE_HOME="$lk_home/.cache" XDG_STATE_HOME="$lk_home/.local/state"
  export WLR_BACKENDS=headless WLR_RENDERER=gles2 GDK_BACKEND=wayland
  if [ -z "${WLR_RENDER_DRM_DEVICE:-}" ]; then
    # None of those (a virtual machine's GPU, say): the first node, as before.
    WLR_RENDER_DRM_DEVICE=$(lk_render_node) || WLR_RENDER_DRM_DEVICE=/dev/dri/renderD128
    echo "session.sh: render node $WLR_RENDER_DRM_DEVICE" >&2
  fi
  export WLR_RENDER_DRM_DEVICE
  # Nothing from the desktop this runs on may leak in: its sockets would take our clicks and keys.
  unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS WAYFIRE_SOCKET WAYFIRE_CONFIG_FILE SWAYSOCK XDG_SESSION_ID XDG_SESSION_TYPE

  lk_config=--session
  [ -z "${LK_BUS_CONFIG:-}" ] || lk_config=--config-file=$LK_BUS_CONFIG
  dbus-daemon "$lk_config" --fork --print-address=3 --print-pid=4 3>"$LK_TMP/bus.addr" 4>"$LK_TMP/bus.pid"
  DBUS_SESSION_BUS_ADDRESS=$(cat "$LK_TMP/bus.addr")
  export DBUS_SESSION_BUS_ADDRESS
  if [ "${LK_SYSTEM_BUS:-}" = 1 ]; then
    dbus-daemon "$lk_config" --fork --print-address=3 --print-pid=4 3>"$LK_TMP/system-bus.addr" 4>"$LK_TMP/system-bus.pid"
    DBUS_SYSTEM_BUS_ADDRESS=$(cat "$LK_TMP/system-bus.addr")
    export DBUS_SYSTEM_BUS_ADDRESS
  fi

  ini=${WAYFIRE_INI:-}
  if [ -z "$ini" ]; then
    ini=$LK_TMP/wayfire.ini
    plugins="place ipc ipc-rules stipc animate session-lock foreign-toplevel"
    [ "${BLUR:-1}" = 0 ] || plugins="$plugins blur"
    cat >"$ini" <<EOF
[core]
plugins = $plugins
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = ${SIZE:-1280x800}@60000
position = 0,0
scale = ${SCALE:-1}

EOF
    if [ -n "${BLUR_INI:-}" ]; then
      cat "$BLUR_INI" >>"$ini"
    else
      cat >>"$ini" <<EOF
[blur]
blur_by_default = all
method = kawase
kawase_offset = 3.5
kawase_iterations = 3
kawase_degrade = 3
saturation = 1.4
alpha_threshold = 0.5
alpha_exponent = 2.0
EOF
    fi
  fi
  wayfire -c "$ini" >"$LK_TMP/wayfire.log" 2>&1 &
  LK_WAYFIRE=$!
  i=0
  while [ $i -lt 100 ]; do
    socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' 2>/dev/null | head -n 1)
    [ -z "$socket" ] || break
    kill -0 "$LK_WAYFIRE" 2>/dev/null || {
      echo "session.sh: Wayfire exited; see $LK_TMP/wayfire.log" >&2
      sed -n '1,20p' "$LK_TMP/wayfire.log" >&2
      return 1
    }
    sleep 0.1
    i=$((i + 1))
  done
  [ -n "${socket:-}" ] || {
    echo "session.sh: Wayfire made no socket in 10 s; see $LK_TMP/wayfire.log" >&2
    return 1
  }
  WAYLAND_DISPLAY=$(basename "$socket")
  export WAYLAND_DISPLAY
}

# session_run NAME [ARGS...]: starts $AUTARK_BIN/NAME (or NAME from PATH) in the background.
session_run() {
  lk_name=$1
  shift
  bin=$AUTARK_BIN/$lk_name
  [ -x "$bin" ] || bin=$lk_name
  "$bin" "$@" >"$LK_TMP/$lk_name.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
}

# session_wait_view TEXT [SECONDS]: until a view whose app-id or title has TEXT is up.
session_wait_view() {
  python3 -I "$LK_HERE/wf.py" wait-view "$1" "${2:-15}"
}

# session_members: the pids of everything that belongs to the session, one per line: every process whose
# environment has this session's XDG_RUNTIME_DIR. That is what it started, and also what its bus started on its own
# (a D-Bus-activated daemon such as autark-ai gets the bus's environment, and outlives the app that asked for it).
# Never this shell: it is the one asking. (Call it as `x=$(session_members)`, not in a pipeline: a `tr` or `wc` on
# the other side of one would carry the variable too, and be listed.) Nothing is listed unless the session's folder is a /tmp/lk.* one.
session_members() {
  case ${LK_TMP:-} in /tmp/lk.?*) ;; *) return 0 ;; esac
  # One grep over every environment (NUL-separated, so -z): the files of those with exactly this line.
  # (Without the variable itself, or the grep would find itself.)
  env -u XDG_RUNTIME_DIR grep -lzxF "XDG_RUNTIME_DIR=$LK_TMP/run" /proc/[0-9]*/environ 2>/dev/null | while read -r lk_env; do
    lk_pid=${lk_env#/proc/}
    lk_pid=${lk_pid%/environ}
    [ "$lk_pid" = "$$" ] || echo "$lk_pid"
  done
  return 0
}

# session_stop: ends everything the session started or its bus started, then removes it. What would not stop is
# killed, and what outlives even that is said on stderr and left in LK_LEFT (shoot.sh then fails).
session_stop() {
  [ -n "${LK_TMP:-}" ] || return 0
  # Apps first, so the bus is still there while they quit; then the compositor and the bus.
  for pid in $LK_PIDS; do kill "$pid" 2>/dev/null || true; done
  [ -z "${LK_WAYFIRE:-}" ] || kill "$LK_WAYFIRE" 2>/dev/null || true
  for lk_bus in "$LK_TMP/bus.pid" "$LK_TMP/system-bus.pid"; do
    [ ! -s "$lk_bus" ] || kill "$(cat "$lk_bus")" 2>/dev/null || true
  done
  lk_try=0
  while [ $lk_try -lt 20 ]; do
    LK_LEFT=$(session_members)
    [ -n "$LK_LEFT" ] || break
    # shellcheck disable=SC2086
    if [ $lk_try -lt 10 ]; then kill $LK_LEFT 2>/dev/null || true; else kill -KILL $LK_LEFT 2>/dev/null || true; fi
    sleep 0.1
    lk_try=$((lk_try + 1))
  done
  LK_LEFT=$(session_members)
  if [ -n "$LK_LEFT" ]; then
    echo "session.sh: still running after the session ended:" >&2
    for lk_pid in $LK_LEFT; do
      printf '  %s %s\n' "$lk_pid" "$(tr '\0' ' ' <"/proc/$lk_pid/cmdline" 2>/dev/null | cut -c1-100)" >&2
    done
  fi
  wait 2>/dev/null || true
  if [ "${KEEP:-0}" = 1 ]; then
    echo "kept $LK_TMP" >&2
  else
    rm -rf "$LK_TMP"
  fi
  LK_TMP=
}

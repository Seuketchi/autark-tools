#!/bin/sh
# Shots and figures of the desktop widgets on a fake laptop, inside bubblewrap (sandbox.sh, as settings.sh, files.sh and
# notes.sh). Nothing of the real system is inside: no network, private session and system buses on which nothing is
# started by name, and a made-up HOME with its own note, layout and weather reply. On those buses are stand-ins for
# UPower, logind, autark-manor and autark-stats; the script refuses to go on with any other bus. Never your desktop, your
# wallpaper, your Manor or your location.
#
#   tests/look/widgets.sh <state>...   writes tests/look/out/<state>.png for each: the desktop in that state
#   tests/look/widgets.sh measure      what autark-notifyd does with the widgets shown, covered, shown again, locked,
#                                      unlocked and off (tests/power/widgets.sh judges these figures)
#   tests/look/widgets.sh selftest     checks the sandbox, the stand-ins and the clock
#
# A state is a file in tests/look/widgets-states, read as shell. Each of these may be left out, and the same name in
# capitals in the environment wins over the file (MODE=dark tests/look/widgets.sh desktop):
#   mode=light      or dark
#   look=frost      or linen
#   size=1920x1080  the screen, in logical pixels
#   now=2026-12-28T16:20:00+08:00   the clock everything inside takes for now; '' for the real one
#   panels=yes      autark-bar and autark-dock, which the grid keeps clear of
#   battery=discharging   fake_upower: discharging, charging, full, low, none (no battery at all), off (no UPower)
#   manor=ok        fake_manor: ok, empty, stale, offline, refused, locked, bad, waiting, unconfigured, off (no service)
#   stats=on        off: no autark-stats
#   note=checklist  the pinned note: checklist, plain (no boxes), none (nothing pinned)
#   weather=on      off (switched off), nowhere (no location set)
#   windows=        real windows over the desktop, 'X Y W H' each, ';' between them
#   before=         shell run inside before anything of Autark's starts (to write widgets.toml, say)
#   steps=          input once the widgets are up, as STEPS (sandbox.sh's run_steps), in logical screen pixels
#   after=          shell run inside after the input (to check a file, say); it fails the shot if it fails
#   surface=autark-desktop-widgets   the surface waited for before the shot; '' when the state shows no widgets
#
# Environment (see session.sh for BLUR and KEEP):
#   SCALE=2         device pixels to a logical one (the design's PNGs are at 2)
#   THEME_EXTRA     more lines for theme.toml (default: the design's green accent)
#   BLUR_INI        Wayfire's [blur] section (default: data/wayfire/blur.ini, as installed)
#   SETTLE=2        seconds to wait before the shot
#   MEASURE_SECS=60 how long each phase of 'measure' lasts
#   AUTARK_BIN=...  the built binaries (default $CARGO_TARGET_DIR/debug, or target/debug)
# GTK's animations are off and the clock is fixed, so that two shots of one state are the same picture.
#
# A shot needs: cargo build -p autark-notifyd -p autark-wallpaper -p autark-shot -p autark-bar -p autark-dock,
# cargo build -p autark-notifyd --examples and cargo build -p autark-bar --example fake_stats. Needs bwrap 0.11 or
# later, wayfire, dbus-daemon, gdbus, python3, foot, gcc and a GPU render node.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
: "${CARGO_TARGET_DIR:=$repo/target}"
: "${AUTARK_BIN:=$CARGO_TARGET_DIR/debug}"
# The sandbox is given folders by their whole paths.
case $CARGO_TARGET_DIR in /*) ;; *) CARGO_TARGET_DIR=$PWD/$CARGO_TARGET_DIR ;; esac
case $AUTARK_BIN in /*) ;; *) AUTARK_BIN=$PWD/$AUTARK_BIN ;; esac

. "$here/sandbox.sh"

STATE_VARS='MODE LOOK SIZE NOW PANELS BATTERY MANOR STATS NOTE WEATHER WINDOWS STEPS'
# LOOK, SIZE and STEPS are among sandbox.sh's own.
SANDBOX_VARS='MODE NOW PANELS BATTERY MANOR STATS NOTE WEATHER WINDOWS MEASURE_SECS'
SHIM=/tmp/stage/bin/clock.so

# The fixtures' times are the wall's, at +08:00.
sandbox_more() {
  arg --setenv TZ Asia/Manila
}

# state_of NAME: reads widgets-states/NAME.sh; what the environment sets of STATE_VARS wins over it.
state_of() {
  case $1 in "" | */* | .*) die "no state '$1'" ;; esac
  [ -f "$here/widgets-states/$1.sh" ] ||
    die "no state '$1' (there are: $(cd "$here/widgets-states" && ls | sed 's/\.sh$//' | tr '\n' ' '))"
  mode=light look=frost size=1920x1080 now=2026-12-28T16:20:00+08:00 panels=yes
  battery=discharging manor=ok stats=on note=checklist weather=on
  windows='' before='' steps='' after='' surface=autark-desktop-widgets
  . "$here/widgets-states/$1.sh"
  for var in $STATE_VARS; do
    low=$(echo "$var" | tr '[:upper:]' '[:lower:]')
    eval "[ -z \"\${$var+1}\" ] || $low=\$$var"
  done
  case $mode in light | dark) ;; *) die "the mode is light or dark, not '$mode'" ;; esac
  width=${size%x*}
  height=${size#*x}
}

run_preps() {
  prep_base
  # The selftest prepares no state in particular: the desktop's, then.
  state_of "${1:-desktop}"
  NOTE=$note WEATHER=$weather sh "$here/prep/widgets.sh"
  prep_done
}

# Both buses are the sandbox's own, or nothing of Autark's starts.
private_buses() {
  for address in "${DBUS_SESSION_BUS_ADDRESS:-}" "${DBUS_SYSTEM_BUS_ADDRESS:-}"; do
    # '..' climbs out of /tmp, and in a list the next bus could be the real one.
    case $address in
      *..* | *\;*) ;;
      unix:path=/tmp/*) continue ;;
    esac
    die "refusing: not a private bus: '$address'"
  done
}

# clock COMMAND...: COMMAND under the fixed clock, when the state has one. What it starts in the background keeps it.
clock() {
  if [ -z "$now" ]; then
    "$@"
    return
  fi
  LK_FIXED_CLOCK=$(date -d "$now" +%s) || die "not a time: '$now'"
  export LK_FIXED_CLOCK AUTARK_WIDGETS_NOW="$now" LD_PRELOAD=$SHIM
  "$@"
  unset LD_PRELOAD
}

# fake NAME BUS SERVICE [WORD]: a stand-in from the examples, up before anyone asks for it.
fake() {
  clock session_run "examples/$1" --private-bus ${4:+"$4"}
  eval "pid_$1=\${LK_PIDS##* }"
  gdbus wait "--$2" --timeout 10 "$3" || die "$1 never took its name: $(cat "$LK_TMP/examples/$1.log")"
}

# relay_up: passes what is said on $LK_TMP/relay.sock to Wayfire's IPC and back. Killing it ($pid_relay) cuts the
# connection of whoever goes through it, and calling this again gives it back.
relay_up() {
  cat >"$LK_TMP/relay.py" <<'EOF'
import os, socket, sys, threading

listen, real = sys.argv[1], sys.argv[2]

def pass_on(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    for end in (a, b):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

if os.path.exists(listen):
    os.unlink(listen)
server = socket.socket(socket.AF_UNIX)
server.bind(listen)
server.listen()
while True:
    ours, _ = server.accept()
    theirs = socket.socket(socket.AF_UNIX)
    theirs.connect(real)
    threading.Thread(target=pass_on, args=(ours, theirs), daemon=True).start()
    threading.Thread(target=pass_on, args=(theirs, ours), daemon=True).start()
EOF
  wayfire_socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayfire-*.socket' | head -n 1)
  python3 -I "$LK_TMP/relay.py" "$LK_TMP/relay.sock" "$wayfire_socket" >"$LK_TMP/relay.log" 2>&1 &
  pid_relay=$!
  LK_PIDS="$LK_PIDS $pid_relay"
  sleep 1
}

start_fakes() {
  mkdir -p "$LK_TMP/examples"
  [ "$battery" = off ] || fake fake_upower system org.freedesktop.UPower "$battery"
  fake fake_logind system org.freedesktop.login1
  [ "$manor" = off ] || fake fake_manor session org.autark.Manor1 "$manor"
  [ "$stats" = off ] || fake fake_stats session org.autark.Stats1
}

# The private desktop for the state read by state_of, with the stand-ins up and the wallpaper drawn.
desktop_up() {
  scale=${SCALE:-2}
  SIZE=$(awk "BEGIN { printf \"%dx%d\", $width * $scale, $height * $scale }")
  export SIZE SCALE="$scale" LOOK="$look"
  export THEME_EXTRA="${THEME_EXTRA-accent = \"green\"}"
  export BLUR_INI="${BLUR_INI:-$repo/data/wayfire/blur.ini}"
  # Where W-03's code reads the weather from: no request leaves (there is no network either).
  export AUTARK_WEATHER_FILE="$HOME/weather.json"
  start_session "$mode"
  private_buses
  mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
  printf '[Settings]\ngtk-enable-animations=false\ngtk-cursor-blink=false\n' >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"
  [ -z "$before" ] || eval "$before"
  start_fakes
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || die "the wallpaper never showed up: $(cat "$LK_TMP/autark-wallpaper.log")"
  if [ "$panels" = yes ]; then
    for panel in autark-bar autark-dock; do
      clock session_run $panel
      session_wait_view $panel 15 || die "$panel never showed up: $(cat "$LK_TMP/$panel.log")"
    done
  fi
}

notifyd_up() {
  clock session_run autark-notifyd
  notifyd=${LK_PIDS##* }
  gdbus wait --session --timeout 15 org.autark.Notifications1 ||
    die "notifyd never took its name: $(cat "$LK_TMP/autark-notifyd.log")"
  [ -z "$surface" ] || session_wait_view "$surface" 15 ||
    die "no $surface: $(cat "$LK_TMP/autark-notifyd.log")"
}

# Real windows over the desktop, each a terminal that shows nothing and changes nothing.
open_windows() {
  n=0
  rest=$1
  while [ -n "$rest" ]; do
    one=${rest%%;*}
    case $rest in *\;*) rest=${rest#*;} ;; *) rest= ;; esac
    n=$((n + 1))
    clock session_run foot --app-id "lk.window$n" -o cursor.blink=no -o resize-by-cells=no sh -c 'printf "\033[?25l"; exec sleep 3600'
    session_wait_view "lk.window$n" 15 || die "no window: $(cat "$LK_TMP/foot.log")"
    # shellcheck disable=SC2086 # four numbers
    place_window "lk.window$n" $one
  done
}

shoot() {
  inside
  export HOME=/tmp/home XDG_CONFIG_HOME=/tmp/home/.config XDG_DATA_HOME=/tmp/home/.local/share
  export XDG_STATE_HOME=/tmp/home/.local/state
  state_of "$1"
  desktop_up
  notifyd_up
  open_windows "$windows"
  # The pointer starts in the middle of the screen: park it at the right edge, where nothing lights up.
  wf move "$((width - 1))" "$((height / 2))"
  # The note is read, the stand-ins have answered and the cards are drawn.
  sleep 1
  run_steps "$steps"
  [ -z "$after" ] || eval "$after" || die "the state's check failed"
  sleep "${SETTLE:-2}"
  kill -0 "$notifyd" 2>/dev/null || die "notifyd stopped: $(cat "$LK_TMP/autark-notifyd.log")"
  take_shot
}

# watching NAME: how many watch the stand-in, as it last said. Without its log nobody can tell, and 0 would be a guess.
watching() {
  log=$LK_TMP/examples/$1.log
  [ -f "$log" ] || die "no log of $1: nobody can tell who watches it"
  sed -n 's/.* \([0-9][0-9]*\) watching$/\1/p' "$log" | tail -n 1 | grep . || echo 0
}

# asks: how often the stand-ins have been asked to watch, since they started.
asks() {
  cat "$LK_TMP/examples/fake_stats.log" "$LK_TMP/examples/fake_manor.log" | grep -c ': watch[( ]' || true
}

# phase NAME: one line of what notifyd does over MEASURE_SECS, once it has had a sixth of that to settle. interval is
# what autark-stats was last asked for, and asked how often either was asked to watch since $mark.
phase() {
  secs=${MEASURE_SECS:-60}
  sleep "$(((secs + 5) / 6))"
  figures=$(python3 -I - "$notifyd" "$LK_TMP/autark-notifyd.log" "$secs" <<'EOF'
import glob, re, sys, time

pid, log, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])

def read():
    # utime and stime: CPU ticks of the whole process, threads that have ended among them.
    fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    # Timeslices, thread by thread: how often each ran.
    slices = {}
    for path in glob.glob(f"/proc/{pid}/task/*/schedstat"):
        try:
            slices[path] = int(open(path).read().split()[2])
        except OSError:
            pass
    commits = len(re.findall(r"-> wl_surface[#@]\d+\.commit\(", open(log, errors="replace").read()))
    return ticks, slices, commits

ticks, slices, commits = read()
time.sleep(seconds)
later_ticks, later_slices, later_commits = read()
ran = sum(n - slices.get(thread, 0) for thread, n in later_slices.items())
print(f"commits={later_commits - commits} ticks={later_ticks - ticks} timeslices={ran}")
EOF
  )
  # Each on its own line, so that a missing log stops the run.
  stats_watchers=$(watching fake_stats)
  manor_watchers=$(watching fake_manor)
  interval=$(sed -n 's/.*: watch(\([0-9]*\)).*/\1/p' "$LK_TMP/examples/fake_stats.log" | tail -n 1)
  asked=$(($(asks) - mark))
  echo "$1 $figures stats=$stats_watchers manor=$manor_watchers interval=${interval:-none} asked=$asked"
}

# The figures for tests/power/widgets.sh: the widgets shown, with a window beside them, under it, shown again, with the
# session locked, with logind gone and back, unlocked, with Wayfire's connection cut and back under a window, started
# under one, and switched off. Shown again each time, as widgets that stopped for good would cost nothing either.
# Under the real clock: a fixed one would leave nothing to draw.
measure() {
  inside
  export HOME=/tmp/home XDG_CONFIG_HOME=/tmp/home/.config XDG_DATA_HOME=/tmp/home/.local/share
  export XDG_STATE_HOME=/tmp/home/.local/state
  state_of desktop
  now=
  SCALE=${SCALE:-1}
  mark=0
  desktop_up
  relay_up
  start_measured
  phase shown
  open_windows "$((width - 700)) $((height - 500)) 600 350"
  phase infront
  wf place lk.window1 0 0 "$width" "$height"
  phase covered
  kill "${LK_PIDS##* }"
  sleep 1
  phase uncovered
  locked true
  phase locked
  # shellcheck disable=SC2154 # set by fake
  kill "$pid_fake_logind"
  phase logind-gone
  fake fake_logind system org.freedesktop.login1
  locked true
  # The wait before it is asked again has grown meanwhile.
  sleep 60
  phase logind-back
  locked false
  phase unlocked
  open_windows "0 0 $width $height"
  window=${LK_PIDS##* }
  sleep 3
  kill "$pid_relay"
  # Long enough for the failures to count.
  sleep 15
  echo "cut stats=$(watching fake_stats) manor=$(watching fake_manor)"
  relay_up
  # As above.
  sleep 30
  phase cut-back
  kill "$notifyd"
  sleep 2
  mark=$(asks)
  start_measured
  phase started
  mark=0
  kill "$window"
  printf 'desktop = false\n' >"$XDG_STATE_HOME/autark/widgets.toml"
  phase off
}

# notifyd, saying what it draws, with the relay between it and Wayfire's IPC.
start_measured() {
  export WAYLAND_DEBUG=1 WAYFIRE_SOCKET="$LK_TMP/relay.sock"
  notifyd_up
  unset WAYLAND_DEBUG WAYFIRE_SOCKET
}

# locked true|false: the session's LockedHint on the stand-in logind.
locked() {
  gdbus call --system --dest org.freedesktop.login1 --object-path /org/freedesktop/login1/session/auto \
    --method org.freedesktop.login1.Session.SetLockedHint "$1" >/dev/null
}

# answers BUS SERVICE PATH METHOD [ARG...]
answers() {
  bus=$1 dest=$2 path=$3 method=$4
  shift 4
  gdbus call "--$bus" --dest "$dest" --object-path "$path" --method "$method" "$@"
}

property() { # BUS SERVICE PATH INTERFACE NAME
  answers "$1" "$2" "$3" org.freedesktop.DBus.Properties.Get "$4" "$5"
}

# What only this sandbox holds. Runs inside it, a desktop up, after the common checks. $1 is the real HOME.
probe_more() {
  [ "$HOME" = /tmp/home ] && [ "$(id -un)" = ada ] || no "not the made-up person"
  [ ! -e "$1/Notes" ] || no "the real folder of notes shows"
  [ "$(grep -c '^- \[' "$HOME/Notes/Garden/Kitchen garden.md")" = 8 ] || no "the pinned note has not eight items"
  grep -qx 'desktop = true' "$HOME/.local/state/autark/widgets.toml" || no "the widgets are not on the desktop"
  python3 -I -c 'import json, sys; json.load(open(sys.argv[1]))["current"]' "$HOME/weather.json" || no "the weather reply"
  private_buses

  state_of desktop
  # A fixed clock: the same second however long it is asked.
  [ "$(clock date -Iseconds)" = "$now" ] || no "the clock is not fixed: $(clock date -Iseconds)"
  [ "$(date +%s)" != "$(date -d "$now" +%s)" ] || no "the fixed clock stayed on"

  start_fakes
  upower=org.freedesktop.UPower
  [ "$(answers system $upower /org/freedesktop/UPower $upower.EnumerateDevices | grep -o '/devices/' | wc -l)" = 3 ] ||
    no "not three batteries"
  [ "$(property system $upower /org/freedesktop/UPower/devices/DisplayDevice $upower.Device Percentage)" = "(<80.0>,)" ] ||
    no "the laptop's battery"
  login=org.freedesktop.login1
  session=/org/freedesktop/login1/session/auto
  [ "$(property system $login $session $login.Session LockedHint)" = "(<false>,)" ] || no "locked from the start"
  locked true
  [ "$(property system $login $session $login.Session LockedHint)" = "(<true>,)" ] || no "the session does not lock"
  snapshot=$(answers session org.autark.Manor1 /org/autark/Manor1 org.autark.Manor1.Snapshot)
  for word in '"state":"ok"' Dishes Rice 'Soup Mon' Holiday; do
    case $snapshot in *"$word"*) ;; *) no "the Manor has no $word: $snapshot" ;; esac
  done

  # A stand-in claims a name the real desktop listens to: none starts on any other bus, or unasked.
  refused DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket "$AUTARK_BIN/examples/fake_upower" --private-bus
  refused DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket "$AUTARK_BIN/examples/fake_logind" --private-bus
  refused DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus "$AUTARK_BIN/examples/fake_manor" --private-bus
  refused "$AUTARK_BIN/examples/fake_upower"
  refused "$AUTARK_BIN/examples/fake_logind"
  refused "$AUTARK_BIN/examples/fake_manor"
  ! (DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket && private_buses) 2>/dev/null ||
    no "the shot would go on with the real system bus"
  # Nor on an address that climbs out of /tmp, or a list whose next bus is the real one.
  for address in unix:path=/tmp/../run/dbus/system_bus_socket 'unix:path=/tmp/x;unix:path=/run/dbus/system_bus_socket'; do
    ! (DBUS_SYSTEM_BUS_ADDRESS=$address && private_buses) 2>/dev/null || no "the shot would go on with $address"
    refused DBUS_SYSTEM_BUS_ADDRESS="$address" "$AUTARK_BIN/examples/fake_upower" --private-bus
  done

  # shoot.sh's WIDGETS=1 starts notifyd too: with a system bus of its own. From a copy, as the repository can't be
  # written here.
  mkdir /tmp/lookcopy
  for part in "$here"/*; do
    case $part in */out) ;; *) cp -a "$part" /tmp/lookcopy/ ;; esac
  done
  left=$(env -u LK_HOME -u LK_SYSTEM_BUS -u LK_BUS_CONFIG KEEP=1 WIDGETS=1 SIZE=640x480 SETTLE=0 \
    sh /tmp/lookcopy/shoot.sh wall 2>&1) || no "shoot.sh failed: $left"
  kept=$(echo "$left" | sed -n 's/^kept //p')
  [ -n "$kept" ] && [ -s "$kept/system-bus.addr" ] || no "shoot.sh gave notifyd no private system bus"
  rm -rf "$kept"
  # So do its banners: they are notifyd's, with the widgets on by themselves.
  left=$(env -u LK_HOME -u LK_SYSTEM_BUS -u LK_BUS_CONFIG -u WIDGETS KEEP=1 SIZE=640x480 SETTLE=0 \
    sh /tmp/lookcopy/shoot.sh notify 2>&1) || no "shoot.sh notify failed: $left"
  kept=$(echo "$left" | sed -n 's/^kept //p')
  [ -n "$kept" ] && [ -s "$kept/system-bus.addr" ] || no "shoot.sh notify gave notifyd no private system bus"
  rm -rf "$kept"
}

need_binaries() {
  for bin in autark-notifyd autark-wallpaper autark-shot autark-bar autark-dock \
    examples/fake_upower examples/fake_logind examples/fake_manor examples/fake_stats; do
    [ -x "$AUTARK_BIN/$bin" ] || die "no $AUTARK_BIN/$bin (see the head of $sb_name for what to build)"
  done
}

shot() {
  state=$1
  # A wrong name costs nothing: nothing is started yet.
  (state_of "$state")
  find_node
  new_stage
  prepare "$state"
  if ! box "$stage" sh "$sb_script" __shot "$state"; then
    KEEP=1
    die "no shot of $state; the logs are in $stage/logs"
  fi
  mkdir -p "$here/out"
  cp "$stage/shot.png" "$here/out/$state.png"
  echo "$here/out/$state.png"
}

case ${1:-} in
  __prep) run_preps "$2" ;;
  __shot) shoot "$2" ;;
  __measure) measure ;;
  __probe) probe "$2" ;;
  __probe_runtime) probe_runtime ;;
  selftest)
    need_binaries
    selftest
    ;;
  measure)
    need_binaries
    find_node
    new_stage
    prepare desktop
    box "$stage" sh "$sb_script" __measure || {
      KEEP=1
      die "no figures; the logs are in $stage/logs"
    }
    ;;
  "" | -h | --help) sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" ;;
  *)
    need_binaries
    for state in "$@"; do
      # Each in a shell of its own, which clears up after itself.
      (shot "$state")
    done
    ;;
esac

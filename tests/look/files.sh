#!/bin/sh
# Shots, GTK tests and the speed check of Files on a fake laptop, inside bubblewrap (sandbox.sh, as settings.sh).
# Nothing of the real system is inside: no network, private buses, a made-up HOME with its own Trash, and a fake disks
# service with a fake USB stick. Never the real drives, Trash or home.
#
#   tests/look/files.sh <name> <state> [light|dark]   writes tests/look/out/<name>.png: Files in <state>
#   tests/look/files.sh test <filter>                 runs autark-files' tests that match, ignored ones too
#                                                     (TEST_PACKAGE=autark-common: that crate's, on the same desktop)
#   tests/look/files.sh bench                         files-bench.sh's numbers
#   tests/look/files.sh selftest                      checks the sandbox itself
#
# A state: home, folder, folder-list, folder-hidden, folder-empty, folder-error, folder-loading (a folder of 200,000
# files, shot while it is read), folder-narrow, inbox, inbox-empty,
# pictures, recents, recents-empty, trash, trash-empty, search, drive, drive-not-mounted, drive-this-laptop,
# picker-open, picker-save, picker-folder; or any folder of the fake HOME, as '~/Documents'.
#
# Environment (see session.sh for BLUR, BLUR_INI and KEEP):
#   LOOK=frost        or linen
#   THEME_EXTRA       more lines for theme.toml (default: the design's green accent)
#   SIZE=1200x712     the window, and the screen under it, in logical pixels (the picker's: 920x640)
#   SCALE=2           device pixels to a logical one
#   VIEW=list|icons   instead of the state's own view
#   BEFORE='...'      shell words run inside the sandbox before Files starts, instead of the state's own; $low is Low Tide
#   STEPS='click:600,120;sleep:1;type:ab;key:<ctrl> KEY_A'   instead of the state's own input, in window pixels
#   SETTLE=2          seconds to wait before the shot
#   DRIVE='mounted'   the fake_udisks modes (mounted busy slow stuck deny dismissed two hidden unmounted), or none for no
#                     disks service at all. A test's default is none.
#   DISK=small        the stick holds 64 MiB, 40 of them taken, for "no room"; else 12.1 GB free. Its folder is
#                     $FILES_DISK to a test, a file system of its own.
#   AUTARK_BIN=...    the built binaries (default $CARGO_TARGET_DIR/debug, or target/debug)
#
# A shot needs: cargo build -p autark-files -p autark-wallpaper -p autark-shot, and cargo build -p autark-files
# --examples. A test run builds the tests itself. Needs bwrap 0.11 or later, wayfire, dbus-daemon, python3, git, gcc and
# a GPU render node.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
: "${CARGO_TARGET_DIR:=$repo/target}"
: "${AUTARK_BIN:=$CARGO_TARGET_DIR/debug}"
# The sandbox is given folders by their whole paths.
case $CARGO_TARGET_DIR in /*) ;; *) CARGO_TARGET_DIR=$PWD/$CARGO_TARGET_DIR ;; esac
case $AUTARK_BIN in /*) ;; *) AUTARK_BIN=$PWD/$AUTARK_BIN ;; esac

. "$here/sandbox.sh"

SANDBOX_USER=alex
: "${TEST_PACKAGE:=autark-files}"
export TEST_PACKAGE
SANDBOX_VARS='DRIVE DISK VIEW FILES_DEBUG TEST_PACKAGE BEFORE'
STAGE_KEEPS='home root bin drive'
# Under /tmp, not /run/media: Files then lists the stick only while the disks service says it is mounted.
MEDIA=/tmp/drives
STICK="$MEDIA/Field USB"

sandbox_more() {
  # The home passwd names for alex, empty: files-app.sh looks there to be sure HOME is not the real one.
  arg --dir /home/alex
  # HOME is a file system of its own, so that the status bar says the design's "71 GB available": the size is that
  # and the 60 MB or so the made-up files take.
  arg --size 71060000000 --tmpfs /tmp/home
  # And so is the stick, mounted or not: what is moved to it crosses disks, and it can run out of room.
  if [ "${DRIVE-mounted}" != none ] || [ "${DISK:-}" = small ]; then
    case ${DISK:-} in small) bytes=67108864 ;; *) bytes=12100000000 ;; esac
    arg --size "$bytes" --tmpfs "$STICK"
  fi
}

run_preps() {
  prep_base
  FAKE_DRIVE=/tmp/stage/drive sh "$here/prep/files-design.sh" "$1"
  prep_done
}

# The stick's files, and the fake disks service on the private system bus.
start_drive() {
  [ ! -d "$STICK" ] || [ ! -d /tmp/stage/drive ] || cp -a /tmp/stage/drive/. "$STICK/"
  modes=${DRIVE-mounted}
  [ "$modes" != none ] || return 0
  fake=$AUTARK_BIN/examples/fake_udisks
  [ -x "$fake" ] || die "no $fake (cargo build -p autark-files --examples)"
  export AUTARK_FILES_MEDIA=$MEDIA
  # shellcheck disable=SC2086 # the modes are words
  DBUS_SESSION_BUS_ADDRESS=$DBUS_SYSTEM_BUS_ADDRESS FAKE_UDISKS_MEDIA=$MEDIA \
    "$fake" --private-bus "label=Field USB" size=64000000000 $modes >"$LK_TMP/fake_udisks.log" 2>&1 &
  pid=$!
  LK_PIDS="$LK_PIDS $pid"
  sleep 0.5
  kill -0 "$pid" 2>/dev/null || die "fake_udisks stopped: $(cat "$LK_TMP/fake_udisks.log")"
}

# Shuts the folder nobody may open. Only here, inside: out there it could not be removed again.
lock_folders() {
  [ ! -d "$HOME/Documents/Projects/Drafts" ] || chmod 000 "$HOME/Documents/Projects/Drafts"
}

# state_of NAME: what a state opens (open, or a picker's mode), how it looks, what it takes away from the fake HOME
# (before) and its input (steps).
state_of() {
  # Recents and the Trash have no folder to open: their rows of the sidebar, the first and the last, are clicked
  # (click_row) before the steps.
  row=
  open=$HOME
  view=icons
  hidden=false
  picker=
  before=
  steps=
  width=1200
  height=712
  low="$HOME/Documents/Projects/Low Tide"
  case $1 in
    home) ;;
    folder) open=$low ;;
    folder-list) open=$low view=list ;;
    folder-hidden) open=$low view=list hidden=true ;;
    folder-empty) open=$low/Maps before='mkdir "$open"' ;;
    folder-error) open=$low/Drafts before='chmod 000 "$open"' ;;
    folder-narrow) open=$low width=760 ;;
    folder-loading) open=$HOME/Huge before='mkdir "$open" && (cd "$open" && seq 200000 | xargs touch)' ;;
    inbox) open=$HOME/Downloads view=list ;;
    inbox-empty) open=$HOME/Downloads before='find "$open" -mindepth 1 -delete' ;;
    pictures) open=$HOME/Pictures ;;
    recents) row=first steps='sleep:1' ;;
    recents-empty) row=first steps='sleep:1' before='rm "$XDG_DATA_HOME/recently-used.xbel"' ;;
    trash) view=list row=last steps='sleep:1' ;;
    trash-empty) row=last steps='sleep:1' before='rm -r "$XDG_DATA_HOME/Trash"' ;;
    search) open=$HOME/Documents view=list steps='key:<ctrl> KEY_F;sleep:0.5;type:tide;sleep:2' ;;
    drive) open=$STICK ;;
    drive-not-mounted) DRIVE=unmounted ;;
    drive-this-laptop) open=/ ;;
    picker-open) picker=many open=$HOME/Pictures width=920 height=640 ;;
    picker-save) picker=save open=$low view=list width=920 height=640 ;;
    picker-folder) picker=folder open=$HOME/Documents/Projects width=920 height=640 ;;
    "~") ;;
    "~/"*) open=$HOME/${1#"~/"} ;;
    *) die "no state '$1' (see the head of this script)" ;;
  esac
  view=${VIEW:-$view}
  before=${BEFORE-$before}
  steps=${STEPS-$steps}
  # STEPS is all the input there is: no row is clicked for it.
  [ -z "${STEPS+set}" ] || row=
  if [ -n "${SIZE:-}" ]; then
    width=${SIZE%x*}
    height=${SIZE#*x}
  fi
}

# click_row first|last SCALE: clicks the sidebar's first row (Recents) or its last (the Trash), found by its tile in a
# picture of the window, so that the rows' height can change.
click_row() {
  shots=/tmp/home/Pictures/Screenshots
  had=false
  [ ! -d "$shots" ] || had=true
  take_shot
  # It stays on for its thumbnail, over the window.
  kill "${LK_PIDS##* }" 2>/dev/null || true
  wait "${LK_PIDS##* }" 2>/dev/null || true
  y=$(python3 -I -B "$here/sidebar_row.py" /tmp/stage/shot.png "$1" "$2") || die "no sidebar row in the picture"
  # The picture is not one of the person's: Files must not show it.
  rm "$file"
  $had || rmdir "$shots" 2>/dev/null || true
  sleep 0.5
  wf click 80 "$y"
}

# The state file Files starts from: the design's sidebar, and this state's view.
remember() {
  mkdir -p "$XDG_STATE_HOME/autark"
  list=false
  [ "$view" != list ] || list=true
  cat >"$XDG_STATE_HOME/autark/files.toml" <<EOF
favourites = ["~", "~/Documents", "~/Pictures", "~/Videos", "~/Documents/Projects/Low Tide"]
xdg_migrated = true
list_view = $list
show_hidden = $hidden
EOF
}

shoot() {
  inside
  mode=$2
  export HOME=/tmp/home XDG_DATA_HOME=/tmp/home/.local/share XDG_STATE_HOME=/tmp/home/.local/state
  state_of "$1"
  scale=${SCALE:-2}
  # The screen is exactly the window: the shot is the window over the wallpaper, as the design's frames are.
  export SIZE="$((width * scale))x$((height * scale))" SCALE="$scale" LOOK="${LOOK:-frost}"
  export THEME_EXTRA="${THEME_EXTRA-accent = \"green\"}"
  start_session "$mode"
  start_drive
  [ -z "$before" ] || eval "$before"
  lock_folders
  remember
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || die "the wallpaper never showed up: $(cat "$LK_TMP/autark-wallpaper.log")"
  [ ! -f /tmp/stage/bin/ctime.so ] || export LD_PRELOAD=/tmp/stage/bin/ctime.so
  if [ -n "$picker" ]; then
    program=examples/file_dialog
    [ -x "$AUTARK_BIN/$program" ] || die "no $AUTARK_BIN/$program (cargo build -p autark-files --examples)"
    mkdir -p "$LK_TMP/examples"
    session_run $program "$picker" "$open"
  else
    program=autark-files
    session_run $program "$open"
  fi
  unset LD_PRELOAD
  files=${LK_PIDS##* }
  session_wait_view org.autark.Files 15 || die "Files never showed up: $(cat "$LK_TMP/$program.log")"
  place_window org.autark.Files 0 0 "$width" "$height"
  # The pointer starts in the middle of the screen, over a file: park it on the status bar, where nothing lights up.
  wf move 240 "$((height - 6))"
  # The folder is read, and the thumbnails made, before anything is clicked.
  sleep 1
  [ -z "$row" ] || click_row "$row" "$scale"
  run_steps "$steps"
  sleep "${SETTLE:-2}"
  kill -0 "$files" 2>/dev/null || die "Files stopped: $(cat "$LK_TMP/$program.log")"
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
  start_drive
  [ ! -d "$STICK" ] || export FILES_DISK="$STICK"
  export GDK_BACKEND=wayland
  cp -a /tmp/home /tmp/pristine
  ran=0
  failed=
  for exe in "$@"; do
    for name in $("$exe" --list --include-ignored "$filter" | sed -n 's/: test$//p'); do
      case $name in
        # It runs on a Broadway display and no other (speak.rs), which this sandbox doesn't set up.
        *every_control_in_the_window_and_its_questions_has_a_name)
          echo "$sb_name: skipped, it needs Broadway: $name"
          continue
          ;;
      esac
      chmod -R u+rwX /tmp/home
      find /tmp/home -mindepth 1 -delete
      cp -a /tmp/pristine/. /tmp/home/
      lock_folders
      ran=$((ran + 1))
      (cd "$repo/crates/$TEST_PACKAGE" &&
        CARGO_MANIFEST_DIR=$PWD timeout 300 "$exe" --exact "$name" --include-ignored --test-threads=1) || failed="$failed $name"
    done
  done
  [ $ran -gt 0 ] || die "no test matches '$filter'"
  [ -z "$failed" ] || die "failed, of $ran:$failed"
  echo "$sb_name: $ran passed"
}

# The numbers of files-bench.sh, on the desktop it has always had: 1280x800 and no wallpaper.
bench_inside() {
  inside
  export HOME=/tmp/home XDG_DATA_HOME=/tmp/home/.local/share XDG_STATE_HOME=/tmp/home/.local/state
  start_session dark
  measure __measure
}

# files-bench.sh, which takes being sourced with this argument as being inside.
measure() {
  # shellcheck source=files-bench.sh
  . "$here/files-bench.sh"
}

# What only this sandbox holds. Runs inside it, a desktop up, after the common checks.
probe_more() {
  for path in /run/media /media /mnt; do
    [ ! -e "$path" ] || no "$path is there"
  done
  ! grep -qE ' /(run/media|media|mnt)[/ ]' /proc/self/mountinfo || no "a drive of the real system's is mounted"
  [ "$HOME" = /tmp/home ] && [ "$(id -un)" = alex ] || no "not the made-up person"
  [ "$(sed -n 's/^NAME=//p' /etc/os-release)" = '"Autark"' ] || no "the real system's name"

  # The made-up HOME, as the design has it.
  low="$HOME/Documents/Projects/Low Tide"
  [ "$(find "$low" -mindepth 1 -maxdepth 1 -not -name '.*' | wc -l)" = 13 ] || no "Low Tide's items"
  [ "$(find "$HOME" -mindepth 1 -maxdepth 1 -not -name '.*' | wc -l)" = 19 ] || no "the items at home"
  [ "$(find "$HOME/Downloads" -mindepth 1 | wc -l)" = 23 ] || no "the Inbox's items"
  [ "$(find "$HOME/Downloads" -mindepth 1 -mtime +6 | wc -l)" = 7 ] || no "the Inbox's old items"
  [ "$(find "$HOME/.local/share/Trash/files" -mindepth 1 -maxdepth 1 | wc -l)" = 14 ] || no "the Trash's items"
  [ "$(find "$HOME/.local/share/Trash/info" -name '*.trashinfo' | wc -l)" = 14 ] || no "the Trash's info files"
  [ "$(grep -c '<bookmark ' "$HOME/.local/share/recently-used.xbel")" = 15 ] || no "the recent files"
  [ "$(git -C "$HOME/code/tide-tools" worktree list | wc -l)" = 2 ] || no "the linked worktree"
  [ -d "$HOME/Documents/Projects/Winter/.git" ] || no "the second repo"
  lock_folders
  ! ls "$HOME/Documents/Projects/Drafts" >/dev/null 2>&1 || no "the unreadable folder can be read"
  old=$(LD_PRELOAD=/tmp/stage/bin/ctime.so stat -c '%Y %Z' "$HOME/Downloads/sensor.log")
  [ "${old% *}" = "${old#* }" ] || no "an old file's status time is not its change time"

  # The stick: a file system of its own, of the size asked for.
  case ${DISK:-} in small) low_mb=20 high_mb=25 ;; *) low_mb=11000 high_mb=11600 ;; esac
  [ "$(stat -c %d "$STICK")" != "$(stat -c %d "$HOME")" ] || no "the stick is on HOME's file system"
  [ "$(stat -c %d "$HOME")" != "$(stat -c %d /tmp)" ] || no "HOME is not a file system of its own"

  udisks=$AUTARK_BIN/examples/fake_udisks
  [ -x "$udisks" ] || no "build the fakes first: cargo build -p autark-files --examples"
  refused timeout 5 "$udisks"
  refused -u DBUS_SESSION_BUS_ADDRESS timeout 5 "$udisks" --private-bus
  refused "DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus" timeout 5 "$udisks" --private-bus
  start_drive
  [ ! -e "$STICK/notes.txt" ] || no "Mount put files on a stick that holds some"
  free_mb=$(($(stat -f -c '%a * %S' "$STICK") / 1048576))
  [ "$free_mb" -ge $low_mb ] && [ "$free_mb" -le $high_mb ] || no "the stick has $free_mb MiB free"
  served=$(gdbus call --system --dest org.freedesktop.UDisks2 --object-path /org/freedesktop/UDisks2 \
    --method org.freedesktop.DBus.ObjectManager.GetManagedObjects)
  case $served in *"'IdLabel': <'Field USB'>"*) ;; *) no "the fake stick is not on the system bus" ;; esac
  case $served in *"'Size': <uint64 64000000000>"*) ;; *) no "the fake stick has not the size asked for" ;; esac
  case $served in *"b'$STICK'"*) ;; *) no "the stick is not mounted" ;; esac
}

shot() {
  name=$1
  state=$2
  mode=${3:-light}
  case $mode in light | dark) ;; *) die "the mode is light or dark, not '$mode'" ;; esac
  case $name in */*) die "a shot's name has no slash" ;; esac
  for bin in autark-files autark-wallpaper autark-shot; do
    [ -x "$AUTARK_BIN/$bin" ] || die "no $AUTARK_BIN/$bin (cargo build -p autark-files -p autark-wallpaper -p autark-shot)"
  done
  # Before anything is started: a wrong name costs nothing.
  (HOME=/tmp/home XDG_DATA_HOME=/tmp/home/.local/share && state_of "$state")
  # A state that says what the disks service does says it before the sandbox is made.
  [ "$state" != drive-not-mounted ] || DRIVE=unmounted
  find_node
  new_stage
  prepare design
  if ! box "$stage" sh "$sb_script" __shot "$state" "$mode"; then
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
    --manifest-path "$repo/Cargo.toml" -p "$TEST_PACKAGE" --locked --no-run --message-format=json-render-diagnostics \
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
  DRIVE=${DRIVE-none}
  prepare design
  # shellcheck disable=SC2086 # one path to a word
  box "$stage" sh "$sb_script" __tests "$1" $exes
}

bench() {
  [ -x "$AUTARK_BIN/autark-files" ] || die "no $AUTARK_BIN/autark-files (cargo build -p autark-files)"
  # The numbers are compared with each other: the desktop is the same whatever the caller has set.
  unset SIZE SCALE LOOK THEME_EXTRA BLUR BLUR_INI DISK
  DRIVE=none
  find_node
  new_stage
  prepare bare
  status=0
  box "$stage" sh "$sb_script" __bench || status=$?
  mkdir -p "$here/out"
  cp "$stage/logs/files-bench.log" "$here/out/" 2>/dev/null || true
  return $status
}

case ${1:-} in
  __prep) run_preps "$2" ;;
  __shot) shoot "$2" "$3" ;;
  __tests)
    shift
    run_tests "$@"
    ;;
  __bench) bench_inside ;;
  __probe) probe "$2" ;;
  __probe_runtime) probe_runtime ;;
  selftest)
    # Once with the stick as it is, once nearly full. Each in a shell of its own, which clears up after itself.
    (DISK='' DRIVE=mounted && export DISK DRIVE && selftest)
    (DISK=small DRIVE=mounted && export DISK DRIVE && selftest)
    ;;
  test)
    [ $# = 2 ] || die "usage: files.sh test <filter>"
    tests "$2"
    ;;
  bench) bench ;;
  "" | -h | --help) sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" ;;
  *)
    [ $# -ge 2 ] || die "usage: files.sh <name> <state> [light|dark]"
    shot "$@"
    ;;
esac

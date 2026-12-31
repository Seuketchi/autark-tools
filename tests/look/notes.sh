#!/bin/sh
# Shots and GTK tests of Notes on a fake laptop, inside bubblewrap (sandbox.sh, as settings.sh and files.sh). Nothing of
# the real system is inside: no network, private buses, and a made-up HOME with its own folder of notes and its own
# Trash. Never the real notes, Trash, mail or keyring.
#
#   tests/look/notes.sh <name> <state> [light|dark]   writes tests/look/out/<name>.png: Notes in <state>
#   tests/look/notes.sh test <filter>                 runs autark-notes' tests that match, ignored ones too ('': all)
#   tests/look/notes.sh selftest                      checks the sandbox and every variant of the folder of notes
#
# A state is a file in tests/look/notes-states, read as shell. Each of these may be left out:
#   variant=full      the fake folder of notes: see VARIANT below
#   size=1240x760     the window, and the screen under it, in logical pixels (half a screen: 960x760; one file: 820x640)
#   open=             what autark-notes is given: a file or a folder, as "$HOME/Documents/copy-notes.sh"
#   before=           shell run inside before Notes starts
#   steps=            input once the window is up, as STEPS
#
# Environment (see session.sh for BLUR, BLUR_INI and KEEP):
#   LOOK=frost        or linen
#   THEME_EXTRA       more lines for theme.toml (default: the design's green accent, and window_blur, without which
#                     the frame is nearly solid and not the glass the design draws)
#   SIZE, VARIANT     instead of the state's own
#   SCALE=2           device pixels to a logical one
#   STEPS='click:600,120;sleep:1;type:ab;key:<ctrl> KEY_O'   instead of the state's own input, in window pixels (see
#                     shoot.sh). 'outside:Garden/Compost.md' rewrites that note as another program would.
#   SETTLE=2          seconds to wait before the shot
# Shots are taken with GTK's animations and caret blink off, so that two of one state are the same picture. After keys
# GTK draws a focus ring and puts it away a few seconds later: steps that end in keys end in sleep:5 where the ring
# should not show.
#   AUTARK_BIN=...    the built binaries (default $CARGO_TARGET_DIR/debug, or target/debug)
#
# VARIANT (prep/notes-design.sh makes them):
#   full       the design's 22 notes and 25 links in ~/Notes
#   empty      ~/Notes with nothing in it
#   no-links   the 22 notes, none linking to another
#   412, 640   that many notes
#   first-run  no ~/Notes at all
#   missing    notes.toml names a folder that is not there (~/Notes is, so that falling back to it shows)
#   disk-full  ~/Notes on a small file system of its own with no room left
#   no-trash   the Garden folder is read-only, so nothing in it can be moved to the Trash
#
# A shot needs: cargo build -p autark-notes -p autark-wallpaper -p autark-shot. A test run builds the tests itself.
# Needs bwrap 0.11 or later, wayfire, dbus-daemon, python3, gio and a GPU render node.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
: "${CARGO_TARGET_DIR:=$repo/target}"
: "${AUTARK_BIN:=$CARGO_TARGET_DIR/debug}"
# The sandbox is given folders by their whole paths.
case $CARGO_TARGET_DIR in /*) ;; *) CARGO_TARGET_DIR=$PWD/$CARGO_TARGET_DIR ;; esac
case $AUTARK_BIN in /*) ;; *) AUTARK_BIN=$PWD/$AUTARK_BIN ;; esac

. "$here/sandbox.sh"

SANDBOX_VARS='VARIANT'
VARIANTS='full empty no-links 412 640 first-run missing disk-full no-trash'
# Room for the sample notes and little more; fill_disk takes the rest.
FULL_DISK=524288

sandbox_more() {
  [ "${VARIANT:-full}" != disk-full ] || arg --size "$FULL_DISK" --tmpfs /tmp/home/Notes
}

run_preps() {
  prep_base
  sh "$here/prep/notes-design.sh" "${1:-${VARIANT:-full}}"
  prep_done
}

# What a variant needs done to the folder once it is in place. Only here, inside: out there a read-only folder could not
# be removed again.
spoil() {
  case $VARIANT in
    disk-full) head -c "$FULL_DISK" /dev/zero >"$HOME/Notes/.full" 2>/dev/null || true ;;
    no-trash) chmod a-w "$HOME/Notes/Garden" ;;
  esac
}

# state_of NAME: reads notes-states/NAME; the environment's VARIANT, SIZE and STEPS win over it.
state_of() {
  case $1 in "" | */* | .*) die "no state '$1'" ;; esac
  [ -f "$here/notes-states/$1" ] || die "no state '$1' (there are: $(ls "$here/notes-states" | tr '\n' ' '))"
  variant=full
  size=1240x760
  open=
  before=
  steps=
  . "$here/notes-states/$1"
  variant=${VARIANT:-$variant}
  case " $VARIANTS " in *" $variant "*) ;; *) die "no variant '$variant' (there are: $VARIANTS)" ;; esac
  size=${SIZE:-$size}
  width=${size%x*}
  height=${size#*x}
  steps=${STEPS-$steps}
}

# Another program rewrites the note at $1, as a sync does: a whole new file, renamed over it.
outside() {
  [ -f "$1" ] || die "no note to rewrite: $1"
  { cat "$1" && printf '\nAdded by another program.\n'; } >"${1%/*}/.outside"
  mv "${1%/*}/.outside" "$1"
}

# run_steps (sandbox.sh), and 'outside:PATH' for a note in ~/Notes.
notes_steps() {
  notes_ifs=$IFS
  set -f
  IFS=';'
  for notes_step in $1; do
    IFS=$notes_ifs
    case $notes_step in
      outside:*) outside "$HOME/Notes/${notes_step#outside:}" ;;
      *) run_steps "$notes_step" ;;
    esac
  done
  IFS=$notes_ifs
  set +f
}

shoot() {
  inside
  mode=$2
  export HOME=/tmp/home XDG_CONFIG_HOME=/tmp/home/.config XDG_DATA_HOME=/tmp/home/.local/share
  export XDG_STATE_HOME=/tmp/home/.local/state
  state_of "$1"
  VARIANT=$variant
  scale=${SCALE:-2}
  # The screen is exactly the window: the shot is the window over the wallpaper, as the design's frames are.
  export SIZE="$((width * scale))x$((height * scale))" SCALE="$scale" LOOK="${LOOK:-frost}"
  design='accent = "green"
window_blur = true'
  export THEME_EXTRA="${THEME_EXTRA-$design}"
  start_session "$mode"
  # No animations and no blinking caret: a focus ring or a scrollbar caught half faded, or the caret caught off, would
  # make two shots of one state differ.
  mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
  printf '[Settings]\ngtk-enable-animations=false\ngtk-cursor-blink=false\n' >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"
  spoil
  [ -z "$before" ] || eval "$before"
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || die "the wallpaper never showed up: $(cat "$LK_TMP/autark-wallpaper.log")"
  session_run autark-notes ${open:+"$open"}
  notes=${LK_PIDS##* }
  session_wait_view org.autark.Notes 15 || die "Notes never showed up: $(cat "$LK_TMP/autark-notes.log")"
  place_window org.autark.Notes 0 0 "$width" "$height"
  # The pointer starts in the middle of the screen, over a note: park it under the sidebar, where nothing lights up.
  wf move 100 "$((height - 6))"
  # The folder is read and drawn before anything is pressed.
  sleep 1
  notes_steps "$steps"
  sleep "${SETTLE:-2}"
  kill -0 "$notes" 2>/dev/null || die "Notes stopped: $(cat "$LK_TMP/autark-notes.log")"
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
  export GDK_BACKEND=wayland
  cp -a /tmp/home /tmp/pristine
  ran=0
  failed=
  for exe in "$@"; do
    # One name to a line: none has a space.
    for name in $("$exe" --list --include-ignored "$filter" | sed -n 's/: test$//p'); do
      chmod -R u+rwX /tmp/home
      find /tmp/home -mindepth 1 -delete
      cp -a /tmp/pristine/. /tmp/home/
      ran=$((ran + 1))
      (cd "$repo/crates/autark-notes" &&
        CARGO_MANIFEST_DIR=$PWD timeout 300 "$exe" --exact "$name" --include-ignored --test-threads=1) || failed="$failed $name"
    done
  done
  [ $ran -gt 0 ] || die "no test matches '$filter'"
  [ -z "$failed" ] || die "failed, of $ran:$failed"
  echo "$sb_name: $ran passed"
}

# What only this sandbox holds: the made-up folder of notes and a Trash of its own. Runs inside it, a desktop up, after
# the common checks. $1 is the real HOME.
probe_more() {
  [ "$HOME" = /tmp/home ] && [ "$(id -un)" = ada ] || no "not the made-up person"
  [ ! -e "$1/Notes" ] || no "the real folder of notes shows"
  vault=$HOME/Notes
  case $VARIANT in
    empty | first-run) notes=0 links=0 ;;
    no-links) notes=22 links=0 ;;
    412) notes=412 links= ;;
    640) notes=640 links= ;;
    *) notes=22 links=25 ;;
  esac
  if [ "$VARIANT" = first-run ]; then
    [ ! -e "$vault" ] && [ ! -e "$XDG_CONFIG_HOME/autark/notes.toml" ] && [ ! -e "$XDG_STATE_HOME/autark/notes-vault" ] ||
      no "something says where the notes are"
  else
    [ "$(find "$vault" -name '*.md' | wc -l)" = $notes ] || no "not $notes notes"
  fi
  if [ -n "$links" ] && [ "$links" != 0 ]; then
    [ "$(grep -rhoF '[[' "$vault" | wc -l)" = $links ] || no "not $links links"
    [ "$(ls -t "$vault"/*/*.md "$vault"/*.md | head -n 1)" = "$vault/Garden/Kitchen garden.md" ] ||
      no "the last note written is not Kitchen garden"
    grep -q '^pinned = \["Garden/Kitchen garden.md", "Home/House jobs.md"\]$' "$vault/.autark-notes/state.toml" ||
      no "the pinned notes"
    [ -d "$vault/Trips/Someday" ] || no "the empty folder"
  elif [ "$links" = 0 ] && [ -d "$vault" ]; then
    ! grep -rqF '[[' "$vault" || no "a note links somewhere"
  fi
  if [ "$VARIANT" = missing ]; then
    grep -qxF 'vault = "~/Drive/Notes"' "$XDG_CONFIG_HOME/autark/notes.toml" && [ ! -e "$HOME/Drive" ] ||
      no "notes.toml does not name a missing folder"
  fi

  # What is moved to the Trash goes to the made-up one.
  mkdir -p "$HOME/Documents"
  echo probe >"$HOME/Documents/lk-trash"
  gio trash "$HOME/Documents/lk-trash" || no "nothing can be moved to the Trash"
  [ -f "$XDG_DATA_HOME/Trash/files/lk-trash" ] || no "the Trash is not the made-up one"

  spoil
  case $VARIANT in
    disk-full)
      [ "$(stat -c %d "$vault")" != "$(stat -c %d "$HOME")" ] || no "the notes are on HOME's file system"
      ! (echo probe >"$vault/lk-new") 2>/dev/null || no "the full disk took a new file"
      ;;
    no-trash)
      ! gio trash "$vault/Garden/Compost.md" 2>/dev/null || no "a note in the shut folder went to the Trash"
      [ -f "$vault/Garden/Compost.md" ] || no "the note is gone"
      ;;
    full)
      outside "$vault/Garden/Compost.md"
      grep -qxF 'Added by another program.' "$vault/Garden/Compost.md" || no "a note was not rewritten from outside"
      ;;
  esac
}

shot() {
  name=$1
  state=$2
  mode=${3:-light}
  case $mode in light | dark) ;; *) die "the mode is light or dark, not '$mode'" ;; esac
  case $name in */*) die "a shot's name has no slash" ;; esac
  for bin in autark-notes autark-wallpaper autark-shot; do
    [ -x "$AUTARK_BIN/$bin" ] || die "no $AUTARK_BIN/$bin (cargo build -p autark-notes -p autark-wallpaper -p autark-shot)"
  done
  # Before anything is started: a wrong name costs nothing. The sandbox is made for the state's variant.
  (HOME=/tmp/home && state_of "$state")
  variant=$(HOME=/tmp/home && state_of "$state" && echo "$variant")
  export VARIANT="$variant"
  find_node
  new_stage
  prepare "$VARIANT"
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
    --manifest-path "$repo/Cargo.toml" -p autark-notes --locked --no-run --message-format=json-render-diagnostics \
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
  # Each test makes the notes it needs: the person and nothing of theirs.
  VARIANT=first-run
  export VARIANT
  prepare bare
  # shellcheck disable=SC2086 # one path to a word
  box "$stage" sh "$sb_script" __tests "$1" $exes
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
  selftest)
    # Once for each variant. Each in a shell of its own, which clears up after itself.
    for variant in $VARIANTS; do
      echo "$sb_name: $variant"
      (VARIANT=$variant && export VARIANT && selftest)
    done
    ;;
  test)
    [ $# = 2 ] || die "usage: notes.sh test <filter>"
    tests "$2"
    ;;
  "" | -h | --help) sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" ;;
  *)
    [ $# -ge 2 ] || die "usage: notes.sh <name> <state> [light|dark]"
    shot "$@"
    ;;
esac

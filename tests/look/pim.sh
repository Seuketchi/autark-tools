#!/bin/sh
# Shots and GTK tests of Mail and Contacts on a fake laptop, inside bubblewrap (sandbox.sh, as files.sh). Nothing of
# the real system is inside: no network, private buses on which nothing is started by name, and a made-up HOME. Never
# real mail, contacts, accounts or keyring. Mail is examples/fake_mail (the app's windows over made-up mail), Contacts
# the real app with examples/fake_carddav as its accounts service and address book.
#
#   tests/look/pim.sh <name> <mail|contacts> <state> [light|dark]   writes tests/look/out/<name>.png
#   tests/look/pim.sh test <mail|contacts> <filter>     runs that app's tests that match, ignored ones too ('': all)
#   tests/look/pim.sh selftest                          checks the sandbox itself
#
# A state is a file tests/look/pim-states/<app>-<state>.sh, read as shell. Each of these may be left out, and what the
# environment sets wins over the file:
#   MAIL_STATE=          the situation fake_mail draws (the list is at the top of crates/autark-mail/testing/stub.rs)
#   CONTACTS_STATE=      the situation fake_carddav serves
#   AUTARK_PIM_NOW=      the clock the app is to take for now
#   SIZE=1280x780        the window, and the screen under it, in logical pixels (Contacts: 1000x700; a shot of the
#                        writing window: 680x684)
#   STEPS='click:600,120;sleep:1;type:ab;key:<ctrl> KEY_A'   input once the window is up, in window pixels (see
#                        shoot.sh). 'window:New message' waits for the window of that title and lays it over the whole
#                        screen: the steps after it are in that window.
#   DRAFTS=none          no unsent drafts (else Mail has the two of prep/mail-drafts.sh)
#
# Environment (see session.sh for BLUR, BLUR_INI and KEEP):
#   LOOK=frost           or linen
#   THEME_EXTRA          more lines for theme.toml (default: the design's green accent, window_blur, without which
#                        the frame is nearly solid and not the glass the design draws, and reduce_motion, without which
#                        a shot can catch the apps' own movements on their way; not in the states named *motion*)
#   SCALE=2              device pixels to a logical one
#   SETTLE=2             seconds to wait before the shot
#   AUTARK_MAIL_FIXTURE_BULK=n, AUTARK_MAIL_FIXTURE_MEASURE=ms   as fake_mail.rs and stub.rs say
#   AUTARK_BIN=...       the built binaries (default $CARGO_TARGET_DIR/debug, or target/debug)
# Shots are taken with GTK's animations off, so that two of one state are the same picture.
#
# A shot needs: cargo build -p autark-wallpaper -p autark-shot, and cargo build -p autark-mail --examples (Mail) or
# cargo build -p autark-contacts --bins --examples (Contacts). selftest needs fake_carddav. A test run builds the
# tests itself. Needs bwrap 0.11 or later, wayfire, dbus-daemon, gdbus, python3 and a GPU render node.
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
STATE_VARS='MAIL_STATE CONTACTS_STATE AUTARK_PIM_NOW SIZE STEPS DRAFTS'
# SIZE and STEPS are among sandbox.sh's own.
SANDBOX_VARS='MAIL_STATE CONTACTS_STATE AUTARK_PIM_NOW DRAFTS AUTARK_MAIL_FIXTURE AUTARK_MAIL_FIXTURE_BULK
  AUTARK_MAIL_FIXTURE_MEASURE'

run_preps() {
  prep_base
  sh "$here/prep/pim.sh" "$1"
  prep_done
}

# state_of APP NAME: reads pim-states/APP-NAME.sh. What the environment already sets of STATE_VARS wins over it.
state_of() {
  case $2 in "" | */* | .*) die "no state '$2'" ;; esac
  [ -f "$here/pim-states/$1-$2.sh" ] ||
    die "no state '$2' for $1 (there are: $(cd "$here/pim-states" && ls "$1"-*.sh | sed "s/^$1-//;s/\.sh$//" | tr '\n' ' '))"
  given=
  for var in $STATE_VARS; do
    eval "[ -z \"\${$var+1}\" ]" || {
      eval "given_$var=\$$var"
      given="$given $var"
    }
  done
  . "$here/pim-states/$1-$2.sh"
  for var in $given; do eval "$var=\$given_$var"; done
  # The writing window has its own size, and a state whose steps go to it is a shot of it.
  case "$1;${STEPS:-}" in
    mail\;*"window:New message"*) size=680x684 ;;
    mail\;*) size=1280x780 ;;
    *) size=1000x700 ;;
  esac
  size=${SIZE:-$size}
  width=${size%x*}
  height=${size#*x}
}

# run_steps (sandbox.sh), and 'window:TITLE' for another window of the app.
pim_steps() {
  pim_ifs=$IFS
  set -f
  IFS=';'
  for pim_step in $1; do
    IFS=$pim_ifs
    case $pim_step in
      window:*)
        title=${pim_step#window:}
        session_wait_view "$title" 10 || die "no window '$title'"
        place_window "$title" 0 0 "$width" "$height"
        ;;
      *) run_steps "$pim_step" ;;
    esac
    IFS=';'
  done
  IFS=$pim_ifs
  set +f
}

# The accounts service and its one CardDAV server, on the private session bus.
start_carddav() {
  fake=$AUTARK_BIN/examples/fake_carddav
  [ -x "$fake" ] || die "no $fake (cargo build -p autark-contacts --examples)"
  "$fake" --private-bus >"$LK_TMP/fake_carddav.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
  gdbus wait --session --timeout 10 org.autark.Accounts1 ||
    die "fake_carddav never took its name: $(cat "$LK_TMP/fake_carddav.log")"
}

# shoot APP STATE MODE
shoot() {
  inside
  app=$1
  mode=$3
  export HOME=/tmp/home XDG_CONFIG_HOME=/tmp/home/.config XDG_DATA_HOME=/tmp/home/.local/share
  export XDG_STATE_HOME=/tmp/home/.local/state
  state_of "$app" "$2"
  for var in MAIL_STATE CONTACTS_STATE AUTARK_PIM_NOW; do
    eval "[ -z \"\${$var+1}\" ]" || export "${var?}"
  done
  steps=${STEPS:-}
  scale=${SCALE:-2}
  # The screen is exactly the window: the shot is the window over the wallpaper, as the design's frames are.
  export SIZE="$((width * scale))x$((height * scale))" SCALE="$scale" LOOK="${LOOK:-frost}"
  design='accent = "green"
window_blur = true'
  # The apps' own movements hold still, or a shot can be taken half way; the motion states are there to show them.
  case $2 in
    *motion*) ;;
    *) design="$design
reduce_motion = true" ;;
  esac
  export THEME_EXTRA="${THEME_EXTRA-$design}"
  start_session "$mode"
  [ "${DRAFTS:-}" != none ] || rm -rf "$XDG_STATE_HOME/autark/mail-drafts"
  # No animations: a focus ring or a scrollbar caught half faded would make two shots of one state differ.
  mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
  printf '[Settings]\ngtk-enable-animations=false\n' >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"
  session_run autark-wallpaper
  session_wait_view autark-wallpaper 15 || die "the wallpaper never showed up: $(cat "$LK_TMP/autark-wallpaper.log")"
  case $app in
    mail)
      program=examples/fake_mail
      view=org.autark.MailFixture
      # session_run logs to a file of the program's name.
      mkdir -p "$LK_TMP/examples"
      ;;
    contacts)
      program=autark-contacts
      view=org.autark.Contacts
      start_carddav
      ;;
  esac
  session_run "$program"
  pid=${LK_PIDS##* }
  session_wait_view "$view" 15 || die "$program never showed up: $(cat "$LK_TMP/$program.log")"
  case $steps in
    # The window under the writing window may be wider than that shot's screen: it is asked once, and covered.
    *window:*)
      wf place "$view" 0 0 "$width" "$height"
      sleep 0.5
      ;;
    *) place_window "$view" 0 0 "$width" "$height" ;;
  esac
  # The pointer starts in the middle of the screen: park it in the frame's corner, where nothing lights up.
  wf move 4 "$((height - 4))"
  # What the app fetches is in before anything is clicked.
  sleep 1
  pim_steps "$steps"
  sleep "${SETTLE:-2}"
  kill -0 "$pid" 2>/dev/null || die "$program stopped: $(cat "$LK_TMP/$program.log")"
  [ -z "${AUTARK_MAIL_FIXTURE_MEASURE:-}" ] || grep '^narrowest window' "$LK_TMP/$program.log" || true
  take_shot
}

# run_tests APP FILTER EXE...: each matching test in a process of its own (GTK starts once in one) with a fresh HOME.
run_tests() {
  inside
  app=$1
  filter=$2
  shift 2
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
      (cd "$repo/crates/autark-$app" &&
        CARGO_MANIFEST_DIR=$PWD timeout 300 "$exe" --exact "$name" --include-ignored --test-threads=1) || failed="$failed $name"
    done
  done
  [ $ran -gt 0 ] || die "no test matches '$filter'"
  [ -z "$failed" ] || die "failed, of $ran:$failed"
  echo "$sb_name: $ran passed"
}

# What only this sandbox holds. Runs inside it, a desktop up, after the common checks. $1 is the real HOME.
probe_more() {
  [ "$HOME" = /tmp/home ] && [ "$(id -un)" = alex ] || no "not the made-up person"
  [ -z "${SSH_AUTH_SOCK:-}${GNOME_KEYRING_CONTROL:-}" ] || no "the environment names a keyring or agent"
  keyrings=$(find /run /var /tmp -type s -path '*keyring*' 2>/dev/null)
  [ -z "$keyrings" ] || no "a keyring socket: $keyrings"
  for bus in session system; do
    for name in org.freedesktop.secrets org.autark.Accounts1; do
      owned=$(gdbus call --$bus --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner $name)
      [ "$owned" = "(false,)" ] || no "something already owns $name on the $bus bus"
      ! gdbus call --$bus --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.StartServiceByName $name 0 >/dev/null 2>&1 || no "the $bus bus started $name"
    done
  done

  # Mail's drafts are the made-up person's.
  sh "$here/prep/mail-drafts.sh"
  drafts=$XDG_STATE_HOME/autark/mail-drafts
  [ "$(find "$drafts" -name '*.json' | wc -l)" = 2 ] &&
    [ "$(grep -lF '"from":"alex@example.org"' "$drafts"/*.json | wc -l)" = 2 ] || no "not the two made-up drafts"

  # The fake accounts service starts nowhere but on a private bus, when told so.
  fake=$AUTARK_BIN/examples/fake_carddav
  [ -x "$fake" ] || no "build the fake first: cargo build -p autark-contacts --examples"
  refused timeout 5 "$fake"
  refused -u DBUS_SESSION_BUS_ADDRESS timeout 5 "$fake" --private-bus
  refused "DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus" timeout 5 "$fake" --private-bus
  start_carddav
  served=$(gdbus call --session --dest org.autark.Accounts1 --object-path /org/autark/Accounts1 \
    --method org.autark.Accounts1.List)
  case $served in
    *'"name":"Personal"'*'"carddav":"http://127.0.0.1:'*) ;;
    *) no "the accounts service is not the fake one: $served" ;;
  esac
}

shot() {
  name=$1
  app=$2
  state=$3
  mode=${4:-light}
  case $name in */*) die "a shot's name has no slash" ;; esac
  case $mode in light | dark) ;; *) die "the mode is light or dark, not '$mode'" ;; esac
  case $app in
    mail) bins=examples/fake_mail ;;
    contacts) bins='autark-contacts examples/fake_carddav' ;;
    *) die "the app is mail or contacts, not '$app'" ;;
  esac
  for bin in $bins autark-wallpaper autark-shot; do
    [ -x "$AUTARK_BIN/$bin" ] || die "no $AUTARK_BIN/$bin (see the head of this script)"
  done
  # Before anything is started: a wrong name costs nothing.
  (state_of "$app" "$state")
  find_node
  new_stage
  prepare "$app"
  if ! box "$stage" sh "$sb_script" __shot "$app" "$state" "$mode"; then
    KEEP=1
    die "no shot; the logs are in $stage/logs"
  fi
  mkdir -p "$here/out"
  cp "$stage/shot.png" "$here/out/$name.png"
  echo "$here/out/$name.png"
}

# tests APP FILTER
tests() {
  case $1 in mail | contacts) ;; *) die "the app is mail or contacts, not '$1'" ;; esac
  find_node
  new_stage
  # The test binaries, built out here (the sandbox has no network and no cargo).
  CARGO_TARGET_DIR=$CARGO_TARGET_DIR CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2} nice -n 19 cargo test \
    --manifest-path "$repo/Cargo.toml" -p "autark-$1" --locked --no-run --message-format=json-render-diagnostics \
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
  prepare bare
  # shellcheck disable=SC2086 # one path to a word
  box "$stage" sh "$sb_script" __tests "$1" "$2" $exes
}

case ${1:-} in
  __prep) run_preps "$2" ;;
  __shot) shoot "$2" "$3" "$4" ;;
  __tests)
    shift
    run_tests "$@"
    ;;
  __probe) probe "$2" ;;
  __probe_runtime) probe_runtime ;;
  selftest) selftest ;;
  test)
    [ $# = 3 ] || die "usage: pim.sh test <mail|contacts> <filter>"
    tests "$2" "$3"
    ;;
  "" | -h | --help) sed -n '2,/^set -eu/{/^set -eu/d;s/^# \{0,1\}//;p;}' "$0" ;;
  *)
    [ $# -ge 3 ] || die "usage: pim.sh <name> <mail|contacts> <state> [light|dark]"
    shot "$@"
    ;;
esac

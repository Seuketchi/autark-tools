#!/bin/sh
# Activity in every state the design drew, light and dark, each shot put beside its picture.
#
#   tests/look/activity.sh [picture...]   all of them, or just these: processor, stopped, gpu/activity-card-awake, ...
#
#   DESIGN=dir   the design's folder: round2/<picture>-light.png and -dark.png, and gpu/ the same. Without it the shots
#                are taken and nothing is compared.
#   MODES=light  one mode only (default 'light dark').
#
# First: cargo build -p autark-monitor --bins --examples -p autark-wallpaper -p autark-shot -p autark-settings -p autark-dock
# The graphics card's switches need bwrap, foot (a window for the dock) and, for any state but "isn't ready", a laptop
# with the card.
# The shots are out/activity-<picture>-<mode>.png and the compare images out/compare-activity-<picture>-<mode>.png.
# Everything on screen is made up (PREP=activity, examples/fake_activity.rs), and the real autark-stats is never started.
#
# What the harness cannot draw as the picture does: the screenshot takes the keyboard, so no focus ring shows
# (force-quit-question-keyboard); a window opened by a flag covers Activity before a row can be picked behind it; and the
# stand-in for old figures cannot also leave out the graphics card, which round two did not have.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

pictures='processor memory energy disk network ports details sorted-by-processes empty-search force-quit-window
force-quit-question force-quit-question-keyboard quit-apps-window more-menu quit-all-question waiting stopped old-figures
blur-off 960-wide gpu/activity-processor gpu/activity-960-wide gpu/activity-card-awake gpu/activity-card-asleep
gpu/settings-on gpu/settings-off gpu/settings-not-ready gpu/dock-menu gpu/menu-states-on gpu/menu-states-off
gpu/menu-states-locked'
# shellcheck disable=SC2086 # a list of words
[ $# -gt 0 ] || set -- $pictures

# Nothing of the machine's own may show: its installed apps stay out of the data folders, and its system bus is not
# there. A private bus still activates what /usr/share names, the installed autark-stats among it, so a stand-in that
# fails comes first.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM
mkdir -p "$tmp/share/dbus-1/services"
for data in /usr/share/*; do
  case $data in */applications | */dbus-1) ;; *) ln -s "$data" "$tmp/share/" ;; esac
done
printf '[D-BUS Service]\nName=org.autark.Stats1\nExec=/bin/false\n' >"$tmp/share/dbus-1/services/org.autark.Stats1.service"
export XDG_DATA_DIRS="$tmp/share" DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent
# The dock shows its pins only once a window is open, so Kiln has one.
cat >"$tmp/dock.sh" <<'EOF'
foot --app-id=kiln --title='Harbour at night' --window-size-chars=2x1 sleep 30 &
exec "$1"
EOF

# The graphics card's Settings pane and the dock's menu (prep/graphics.sh). Each runs with a /proc of its own, so no app
# of this laptop counts as open; a card that is not ready is this laptop's with the card's files hidden.
switches() { # picture mode
  bin=${AUTARK_BIN:-$here/../../target/debug}
  own='--dev-bind / / --die-with-parent --unshare-pid --proc /proc'
  hide='--tmpfs /usr/share/autark/nvidia'
  card= size=960x700 ref=$1 program="$bin/autark-settings graphics" steps='move:5,5'
  # A click on Kiln's icon puts its window away, then its menu is asked for.
  menu='sleep:2;click:196,378;sleep:1;rclick:196,378'
  dock="sh $tmp/dock.sh $bin/autark-dock"
  case $1 in
    gpu/settings-on) ;;
    gpu/settings-off) card=off ;;
    gpu/settings-not-ready) program="$hide $program" ;;
    gpu/dock-menu | gpu/menu-states-on) size=760x420 program=$dock steps=$menu ;;
    gpu/menu-states-off) card=kiln-off size=760x420 program=$dock steps=$menu ;;
    gpu/menu-states-locked) size=760x420 program="$hide $dock" steps=$menu ;;
  esac
  case $1 in gpu/menu-states-*) ref=gpu/menu-states ;; esac

  name=activity-$(printf '%s' "$1" | tr / -)-$2
  LOOK=frost PREP=graphics CARD=$card APP=bwrap ARGS="$own $program" SIZE=$size STEPS=$steps \
    THEME_EXTRA='accent = "green"' WINDOW_BLUR=1 NAME=$name "$here/shoot.sh" app "$2" || return 1

  [ -z "${DESIGN:-}" ] || "$here/compare.sh" --ref "$DESIGN/$ref-$2.png" --ours "$here/out/$name.png"
}

shoot() { # picture mode
  case $1 in gpu/settings-* | gpu/dock-menu | gpu/menu-states-*)
    switches "$@"
    return
    ;;
  esac
  # Round two was drawn before the graphics card, so its pictures are shot on a laptop without one.
  fake=activity-no-card size=1240x720 blur=1 args= steps= settle=2
  kiln='click:380,310'
  open="$kiln;click:258,310" # picked and opened
  narrow='click:230,310;click:122,310'
  force="$open;click:901,26" # Force quit...
  more="$open;click:1046,26" # the menu
  card='click:68,210' # the sidebar's line
  case $1 in
    processor) steps=$open ;;
    memory | energy | disk) args="--tab $1" steps=$kiln ;;
    network | ports) args="--tab $1" ;;
    details) steps="$open;click:990,26" ;;
    sorted-by-processes) steps="$kiln;click:1183,253" ;;
    empty-search) steps="$kiln;click:1140,26;type:kilm" ;;
    force-quit-window) args=--force-quit settle=6 ;;
    force-quit-question) steps=$force ;;
    force-quit-question-keyboard) steps="$force;sleep:1;key:KEY_TAB" ;;
    # Lantern is asked first and has stayed open; Tideline is still closing.
    quit-apps-window) args=--quit-apps steps='sleep:5;click:805,390;sleep:9;click:805,486' settle=1 ;;
    more-menu) steps=$more ;;
    quit-all-question) steps="$more;sleep:1;click:872,70" ;;
    waiting) fake=activity-waiting ;;
    stopped) fake= ;;
    old-figures) fake=activity-stale steps=$open settle=9 ;;
    blur-off) blur= steps=$open ;;
    960-wide) size=960x720 steps=$narrow ;;
    gpu/activity-processor) fake=activity steps=$open ;;
    gpu/activity-960-wide) fake=activity size=960x720 steps=$narrow ;;
    gpu/activity-card-awake) fake=activity steps="$kiln;$card" ;;
    gpu/activity-card-asleep) fake=activity-card-asleep steps="$kiln;$card" ;;
    *)
      echo "activity.sh: no picture '$1'" >&2
      return 1
      ;;
  esac

  # The pointer goes where nothing is, so no row is lit and no tooltip opens; an open menu keeps it.
  [ "$1" = more-menu ] || steps="${steps:+$steps;}move:40,660"

  name=activity-$(printf '%s' "$1" | tr / -)-$2
  # The design is drawn with the green accent.
  LOOK=frost PREP=activity FAKES=$fake APP=autark-monitor AUTARK_PROC_ROOT='~/fakeproc' AUTARK_CGROUP_ROOT='~/fakecg' \
    THEME_EXTRA='accent = "green"' WINDOW_BLUR=$blur SIZE=$size ARGS=$args STEPS=$steps SETTLE=$settle NAME=$name \
    "$here/shoot.sh" app "$2" || return 1

  [ -n "${DESIGN:-}" ] || return 0
  case $1 in gpu/*) ref=$DESIGN/$1 ;; *) ref=$DESIGN/round2/$1 ;; esac
  "$here/compare.sh" --ref "$ref-$2.png" --ours "$here/out/$name.png"
}

failed=
for picture in "$@"; do
  for mode in ${MODES:-light dark}; do
    shoot "$picture" "$mode" || failed="$failed $picture-$mode"
  done
done
[ -z "$failed" ] || {
  echo "activity.sh: failed:$failed" >&2
  exit 1
}

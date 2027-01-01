#!/bin/sh
# A screenshot of one surface, in a private headless desktop.
#
#   tests/look/shoot.sh <surface> [light|dark|auto] writes tests/look/out/<surface>-<mode>.png, 1280x800 or SIZE
#
# Surfaces:
#   wall            the wallpaper alone (the reference for measuring the bar's height)
#   bar             wallpaper and the bar
#   dock            wallpaper and the dock
#   desktop         wallpaper, bar and dock
#   blur            the same on a striped wallpaper, to see what the blur does (BLUR=0 turns Wayfire's blur off)
#   launcher        the launcher, empty
#   launcher-typed  the launcher after typing "te"
#   notify          one notification banner;  notify-stack: three from one app;  notify-picture: one with a picture sent as data
#                   (a chat avatar's way, the image-data hint) and a Reply button
#   osd             the key HUD (autark-osd preview; ARGS='volume 60' is the default, see `autark-osd preview`; ARGS2= is a second press)
#   settings        the Settings window (ARGS=... is given to it, for an app that takes a pane or a page)
#   app             any app window: APP=autark-files (the binary's name) and ARGS='...' for what it is given
#   gallery         every class of the shared app sheet in one window (autark-common's autark-gallery example; ARGS=--popover
#                   or --alert opens one; needs `cargo build -p autark-common --examples --features style`)
#   lock            the lock screen (see below)
#
# Environment (see session.sh for the rest):
#   LOOK=linen|frost     the look to draw (default: whatever theme.toml's default is)
#   BLUR=0               no blur in the compositor
#   SIZE=1440x900        the screen's size (default 1280x800)
#   BLUR_INI=data/wayfire/blur.ini   blur as that [blur] section says, not everything (the default)
#   ARGS='...'           words passed to the settings / app surface's binary (split on spaces, no quoting)
#   APP=autark-files     the binary for the `app` surface; the shot waits for a view with that name
#   FAKES='mpris agents rec'   stand-in services on the private bus before the surface starts, to give the Island something live:
#                        mpris (a player playing; mpris-paused), agents (two agents at work with a few weeks of use; agents-idle,
#                        agents-empty: none working / nothing ever ran), rec (a recording)
#                        A name it doesn't know runs examples/fake_<name>, and what follows a dash is the argument it is given
#                        (agents-idle runs fake_agents idle). They need `cargo build -p autark-bar --examples`; each refuses the
#                        live bus.
#   ISLAND_PAGE=music    open the Island on that page once the bar is up (org.autark.Island1.Open on the private bus; a module's id or
#                        its letter); ISLAND_PAGE=grid opens the module grid. A bar surface only (bar, desktop, blur).
#   WIDGETS=1            the clock and calendar widget on the desktop (autark-notifyd, desktop = true)
#   PREP=<id>            run tests/look/prep/<id>.sh before anything starts, with the private HOME: files, config or state a page needs
#                        (see tests/look/prep/README.md)
#   PAGE_HEIGHT=560      how tall the Island's AI Agents page may be before it scrolls (a shot of all of it)
#   STEPS='click:1100,12;sleep:1;type:te;key:KEY_ENTER'   input to send once the surface is up, with Wayfire's stipc
#                        (night:1 / night:0 flips the auto theme's flag the way autark-nightlight does)
#   NIGHT=0|1            the auto theme's night flag before anything starts (the mode `auto` follows it)
#   NAME=...             the file is out/<NAME>.png instead of out/<surface>-<mode>.png
#   SETTLE=2             seconds to wait after everything is up and before the shot
#   AUTARK_BIN=...       where the autark-* binaries are (default target/debug: run `cargo build` first)
#   KEEP=1               keep the temporary folder with the logs, and say where it is
#
# The clock in the bar shows real time, so the bar differs between runs in the clock's text (faketime isn't here).
# measure.py's checks don't read that corner. Needs wayfire, dbus-daemon, python3 and a GPU render node.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

usage() {
  sed -n '2,50p' "$0" | sed 's/^# \{0,1\}//'
  exit "${1:-2}"
}

surface=${1:-}
mode=${2:-light}
[ -n "$surface" ] || usage
[ "$surface" != -h ] && [ "$surface" != --help ] || usage 0
case $mode in light | dark | auto) ;; *) usage ;; esac
case $surface in
  wall | bar | dock | desktop | blur | launcher | launcher-typed | notify | notify-stack | notify-picture | osd | settings | app | gallery | lock) ;;
  *)
    echo "shoot.sh: unknown surface '$surface'" >&2
    usage
    ;;
esac

out=$here/out
mkdir -p "$out"
name=${NAME:-$surface-$mode}
start=$(date +%s)

# A shot is only good if nothing outlives it: a leftover process fails the run, whatever the shot says.
trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
# notifyd asks the system bus for the batteries: wherever it runs it gets one of its own, never this computer's.
case $surface in notify | notify-stack | notify-picture) export LK_SYSTEM_BUS=1 ;; esac
[ "${WIDGETS:-}" != 1 ] || export LK_SYSTEM_BUS=1
session_start "$mode"

# The auto theme's flag, as autark-nightlight writes it: a temporary file renamed over $XDG_RUNTIME_DIR/autark/night.
night_flip() {
  mkdir -p "$XDG_RUNTIME_DIR/autark"
  printf '%s\n' "$1" >"$XDG_RUNTIME_DIR/autark/.night.tmp"
  mv "$XDG_RUNTIME_DIR/autark/.night.tmp" "$XDG_RUNTIME_DIR/autark/night"
  # ...and then what the daemon does after it: the dark or light preference passed on to other GTK apps (settings.ini, gtk.css).
  if [ -x "$AUTARK_BIN/examples/write_gtk_settings" ]; then
    "$AUTARK_BIN/examples/write_gtk_settings" >"$LK_TMP/write_gtk_settings.log" 2>&1 || echo "shoot.sh: write_gtk_settings failed (see $LK_TMP/write_gtk_settings.log)" >&2
  fi
}
[ -z "${NIGHT:-}" ] || night_flip "$NIGHT"

wf() { python3 -I "$here/wf.py" "$@"; }

if [ "$surface" = blur ]; then
  screen=${SIZE:-1280x800}
  python3 -I "$here/measure.py" stripes "$LK_TMP/stripes.png" --width "${screen%x*}" --height "${screen#*x}"
  printf 'wallpaper = "%s"\n' "$LK_TMP/stripes.png" >>"$XDG_CONFIG_HOME/autark/theme.toml"
fi

session_run autark-wallpaper
session_wait_view autark-wallpaper 15 || echo "shoot.sh: the wallpaper never showed up (see $LK_TMP/autark-wallpaper.log)" >&2

# PREP=<id>: what a page needs on disk before the surface starts, made by tests/look/prep/<id>.sh in the private HOME.
if [ -n "${PREP:-}" ]; then
  [ -f "$here/prep/$PREP.sh" ] || {
    echo "shoot.sh: no tests/look/prep/$PREP.sh" >&2
    exit 2
  }
  sh "$here/prep/$PREP.sh"
fi

# PAGE_HEIGHT=560: how tall the Island's AI Agents page may be before it scrolls (island.toml's agents_height), so a shot can show all of it.
if [ -n "${PAGE_HEIGHT:-}" ]; then
  echo "agents_height = $PAGE_HEIGHT" >"$XDG_CONFIG_HOME/autark/island.toml"
fi

# Stand-ins that give the Island something live (see FAKES above). They take their names before the bar looks.
for fake in ${FAKES:-}; do
  ex=$AUTARK_BIN/examples
  case $fake in
    mpris) "$ex/fake_mpris" --private-bus >"$LK_TMP/fake_mpris.log" 2>&1 & ;;
    mpris-paused) "$ex/fake_mpris" --private-bus paused >"$LK_TMP/fake_mpris.log" 2>&1 & ;;
    agents) "$ex/fake_agents" --private-bus >"$LK_TMP/fake_agents.log" 2>&1 & ;;
    agents-idle) "$ex/fake_agents" --private-bus idle >"$LK_TMP/fake_agents.log" 2>&1 & ;;
    agents-empty) "$ex/fake_agents" --private-bus empty >"$LK_TMP/fake_agents.log" 2>&1 & ;;
    rec)
      # The bar's recording item looks for a process called autark-shot in the pid file.
      mkdir -p "$XDG_RUNTIME_DIR/autark"
      cp "$(command -v sleep)" "$LK_TMP/autark-shot"
      "$LK_TMP/autark-shot" 3600 &
      echo $! >"$XDG_RUNTIME_DIR/autark/record.pid"
      ;;
    *)
      # fake_<name>, with what follows a dash as its argument (agents-idle is fake_agents idle).
      base=${fake%%-*}
      extra=
      [ "$base" = "$fake" ] || extra=${fake#*-}
      if [ ! -x "$ex/fake_$base" ]; then
        echo "shoot.sh: unknown fake '$fake'" >&2
        exit 2
      fi
      # shellcheck disable=SC2086 # the argument is one word or none
      "$ex/fake_$base" --private-bus $extra >"$LK_TMP/fake_$base.log" 2>&1 &
      ;;
  esac
  LK_PIDS="$LK_PIDS $!"
done
[ -z "${FAKES:-}" ] || sleep 1

# WIDGETS=1: the clock and calendar on the desktop, from autark-notifyd, which also takes the notification name.
if [ "${WIDGETS:-}" = 1 ]; then
  mkdir -p "$XDG_STATE_HOME/autark"
  printf 'desktop = true\n' >"$XDG_STATE_HOME/autark/widgets.toml"
  session_run autark-notifyd
  session_wait_view autark-notifyd 10 || sleep 2
fi

notify() {
  gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.Notify "$1" 0 "$2" "$3" "$4" '[]' '{}' 30000 >/dev/null
}

case $surface in
  wall) ;;
  bar)
    session_run autark-bar
    session_wait_view autark-bar
    ;;
  dock)
    session_run autark-dock
    session_wait_view autark-dock
    ;;
  desktop | blur)
    session_run autark-bar
    session_run autark-dock
    session_wait_view autark-bar
    session_wait_view autark-dock
    ;;
  launcher | launcher-typed)
    session_run autark-launcher
    session_wait_view autark-launcher || sleep 2
    sleep 1
    [ "$surface" = launcher ] || wf type te
    ;;
  notify | notify-stack | notify-picture)
    session_run autark-notifyd
    # The daemon takes the bus name a moment after it starts.
    i=0
    until gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
      --method org.freedesktop.DBus.NameHasOwner org.freedesktop.Notifications 2>/dev/null | grep -q true; do
      i=$((i + 1))
      [ $i -lt 100 ] || {
        echo "shoot.sh: notifyd never took the notifications name (see $LK_TMP/autark-notifyd.log)" >&2
        exit 1
      }
      sleep 0.1
    done
    notify Files folder "Download finished" "report.pdf is ready in Downloads"
    if [ "$surface" = notify-picture ]; then
      # A 48x48 RGBA picture, a diagonal gradient, as the image-data hint carries it.
      pixels=$(python3 -I -c 'print(", ".join("byte 0x%02x" % v for y in range(48) for x in range(48) for v in (40 + 4 * x, 90, 200 - 3 * y, 255)))')
      gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify Chat 0 '' "Ada" "Are we still on for lunch?" '["reply", "Reply"]' \
        "{\"image-data\": <(48, 48, 192, true, 8, 4, [$pixels])>}" 30000 >/dev/null
    fi
    if [ "$surface" = notify-stack ]; then
      notify Files folder "Download finished" "photos.zip is ready in Downloads"
      notify Files folder "Download finished" "notes.txt is ready in Downloads"
    fi
    sleep 1
    ;;
  osd)
    # The HUD needs PipeWire for a real key press, so this is `preview`: a made-up level, nothing changed.
    # shellcheck disable=SC2086 # ARGS is words on purpose
    session_run autark-osd preview ${ARGS:-volume 60}
    sleep 1
    # A second press while it is up: ARGS2='brightness 30' must change the same HUD, not stack another.
    if [ -n "${ARGS2:-}" ]; then
      # shellcheck disable=SC2086
      session_run autark-osd preview $ARGS2
      sleep 1
    fi
    ;;
  settings)
    # shellcheck disable=SC2086 # ARGS is words on purpose
    session_run autark-settings ${ARGS:-}
    session_wait_view settings
    ;;
  app)
    [ -n "${APP:-}" ] || {
      echo "shoot.sh: the app surface needs APP=<binary>, such as APP=autark-files" >&2
      exit 2
    }
    # shellcheck disable=SC2086
    session_run "$APP" ${ARGS:-}
    session_wait_view "${APP#autark-}" 15 || echo "shoot.sh: $APP never showed up (see $LK_TMP/$APP.log)" >&2
    ;;
  gallery)
    [ -x "$AUTARK_BIN/examples/autark-gallery" ] || {
      echo "shoot.sh: no $AUTARK_BIN/examples/autark-gallery (cargo build -p autark-common --examples --features style)" >&2
      exit 2
    }
    # shellcheck disable=SC2086 # ARGS is words on purpose
    "$AUTARK_BIN/examples/autark-gallery" ${ARGS:-} >"$LK_TMP/autark-gallery.log" 2>&1 &
    LK_PIDS="$LK_PIDS $!"
    session_wait_view Gallery 15 || echo "shoot.sh: the gallery never showed up (see $LK_TMP/autark-gallery.log)" >&2
    ;;
  lock)
    session_run autark-lock
    sleep 2
    ;;
esac

# ISLAND_PAGE=<id|grid>: the Island, opened the way a shortcut opens it. The bar takes the name a moment after it starts, and a page is
# there once its source has been heard from, so this waits for both.
if [ -n "${ISLAND_PAGE:-}" ]; then
  case $surface in bar | desktop | blur) ;; *)
    echo "shoot.sh: ISLAND_PAGE needs a surface with the bar (bar, desktop, blur)" >&2
    exit 2
    ;;
  esac
  i=0
  until gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner org.autark.Island1 2>/dev/null | grep -q true; do
    i=$((i + 1))
    [ $i -lt 100 ] || {
      echo "shoot.sh: the Island never took org.autark.Island1 (see $LK_TMP/autark-bar.log)" >&2
      exit 1
    }
    sleep 0.1
  done
  sleep 1
  if [ "$ISLAND_PAGE" = grid ]; then
    call=ShowGrid
    set --
  else
    call=Open
    set -- "$ISLAND_PAGE"
  fi
  gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island \
    --method "org.autark.Island1.$call" "$@" >/dev/null || {
    echo "shoot.sh: org.autark.Island1.$call failed" >&2
    exit 1
  }
fi

# Input, once the surface is up: "click:X,Y", "rclick:X,Y" (the right button), "move:X,Y", "type:TEXT", "key:COMBO" and "sleep:SECONDS", split on ';'.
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
      night:*) night_flip "$arg" ;;
      *) echo "shoot.sh: unknown step '$step'" >&2 ;;
    esac
    IFS=';'
  done
  IFS=$oldifs
fi

sleep "${SETTLE:-2}"

# autark-shot screen saves the file at once and then stays five seconds for its thumbnail: take the file, stop it.
shots=$HOME/Pictures/Screenshots
"$AUTARK_BIN/autark-shot" screen >"$LK_TMP/autark-shot.log" 2>&1 &
shot=$!
i=0
file=
while [ $i -lt 150 ]; do
  file=$(find "$shots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
  [ -z "$file" ] || break
  sleep 0.1
  i=$((i + 1))
done
sleep 0.2
kill "$shot" 2>/dev/null || true
if [ -z "$file" ]; then
  echo "shoot.sh: autark-shot saved nothing (see $LK_TMP/autark-shot.log)" >&2
  sed -n '1,10p' "$LK_TMP/autark-shot.log" >&2
  KEEP=1
  exit 1
fi
mv "$file" "$out/$name.png"

size=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=s=x:p=0 "$out/$name.png" 2>/dev/null || echo unknown)
[ "$size" = "${SIZE:-1280x800}" ] || echo "shoot.sh: the screenshot is $size, not ${SIZE:-1280x800} (Wayfire's headless output didn't take the mode)" >&2
echo "$out/$name.png ($size, $(($(date +%s) - start)) s)"

#!/bin/sh
# Checks Autark's file chooser behind the real xdg-desktop-portal, on the look harness's private desktop (session.sh).
# It never touches the live session, the system's portal or your ~/.config: the frontend it starts is the session's
# own, told by XDG_DESKTOP_PORTAL_DIR to read a test folder that holds only data/autark.portal and
# data/xdg-desktop-portal/wayfire-portals.conf, and the chooser it starts is the one just built.
#
#   cargo build -p autark-files --bins --example portal_app && cargo build -p autark-bar
#   sh tests/look/test_picker.sh
#
#   1. The frontend starts the chooser as it starts itself, and is not held up by it.
#   2. A GTK4 app that knows nothing of Autark (examples/portal_app, plain gtk::FileDialog) gets the chooser, over its
#      own window, and reads the file picked.
#   3. After the chooser has left for want of work, the next dialog starts it again: the app saves through it.
#   4. Escape is a no.
#   5. The Island's own dialogs (add to the shelf, watch another folder, export a pad) come up and are answered, and the
#      bar is still there: its window is a layer surface, which GTK can't name to the portal without ending the program.
#      The card folds away while the dialog is up, so that all of it shows, and comes back after as it was: the same
#      tiles selected, the pad's preview still up, the keyboard where it was. Only one of its dialogs is up at a time.
#
# Needs xdg-desktop-portal (XDG_DESKTOP_PORTAL if it isn't in /usr/lib or /usr/libexec), and what session.sh needs.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$HERE/session.sh
# The Island's card opens without moving, so its buttons are where they are clicked.
THEME_EXTRA='reduce_motion = true'
export LK_SOURCE THEME_EXTRA
# shellcheck source=session.sh
. "$HERE/session.sh"

# How long the frontend may take to be there. It takes about 0.1 s; a chooser that waited for the frontend while the
# frontend waited for it would hold both until one gave up, 25 s later.
LIMIT_MS=5000
# How long the chooser stays with nothing asked of it: a minute when installed.
IDLE_MS=3000

frontend=${XDG_DESKTOP_PORTAL:-/usr/lib/xdg-desktop-portal}
[ -x "$frontend" ] || frontend=/usr/libexec/xdg-desktop-portal
[ -x "$frontend" ] || { echo "needs xdg-desktop-portal (set XDG_DESKTOP_PORTAL)" >&2; exit 2; }
for bin in "$AUTARK_BIN/autark-files-picker" "$AUTARK_BIN/examples/portal_app" "$AUTARK_BIN/autark-bar"; do
  [ -x "$bin" ] || { echo "needs $bin (see the top of this file for what to build)" >&2; exit 2; }
done
# Wayfire's GPU: not NVIDIA's, on which its headless GLES does not start.
if [ -z "${WLR_RENDER_DRM_DEVICE:-}" ]; then
  for node in /sys/class/drm/renderD*; do
    [ "$(cat "$node/device/vendor" 2>/dev/null)" != 0x10de ] || continue
    [ ! -e "/dev/dri/${node##*/}" ] || { export WLR_RENDER_DRM_DEVICE="/dev/dri/${node##*/}"; break; }
  done
fi

fails=0
# Set by the last line: an end before it is not a pass, whatever was counted.
finished=
fail() {
  echo "FAIL: $*"
  fails=$((fails + 1))
}
ok() { echo "ok: $*"; }
# A failure that leaves nothing for the later steps to go on.
stop() {
  fail "$*"
  for log in frontend picker app autark-bar; do
    [ ! -s "$LK_TMP/$log.log" ] || { echo "--- $log.log"; tail -n 15 "$LK_TMP/$log.log"; }
  done
  exit 1
}
finish() {
  tmp=${LK_TMP:-}
  session_stop
  [ -z "$LK_LEFT" ] || fail "something outlived the session"
  # The frontend's document portal mounts a folder in the session's runtime dir.
  [ -z "$tmp" ] || ! grep -q " $tmp/" /proc/mounts || fail "still mounted under $tmp"
  [ "$fails" = 0 ] || { echo "test_picker.sh: $fails failed"; exit 1; }
  [ -n "$finished" ] || { echo "test_picker.sh: stopped before the end"; exit 1; }
  echo "test_picker.sh: all passed"
}
trap finish EXIT
trap 'exit 130' INT TERM
session_start light || exit 1

wf() { python3 -I "$HERE/wf.py" "$@"; }
# bus METHOD [ARGS...]: a call to the session's bus itself.
bus() {
  method=$1
  shift
  gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method "org.freedesktop.DBus.$method" "$@" 2>/dev/null
}
owned() { bus NameHasOwner "$1" | grep -q true; }
# The pid of the process that has the name.
owner() { bus GetConnectionUnixProcessID "$1" | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p'; }
now_ms() { echo $(($(date +%s%N) / 1000000)); }
# until_ok SECONDS COMMAND...: runs COMMAND every 50 ms until it succeeds; fails after SECONDS.
until_ok() {
  end=$(($(now_ms) + $1 * 1000))
  shift
  until "$@"; do
    [ "$(now_ms)" -lt "$end" ] || return 1
    sleep 0.05
  done
}
# view TEXT KEY: KEY of the first view whose app-id or title has TEXT.
view() { wf view "$1" 2>/dev/null | python3 -I -c 'import json, sys; print(json.load(sys.stdin)[sys.argv[1]])' "$2" 2>/dev/null; }

name=org.freedesktop.impl.portal.desktop.autark
chooser=org.autark.FilePicker

# The test folder the frontend reads its portals and its choice among them from.
portals=$LK_TMP/portals
mkdir -p "$portals"
cp "$LK_REPO/data/autark.portal" "$LK_REPO/data/xdg-desktop-portal/wayfire-portals.conf" "$portals/"

# The chooser as the session bus starts it, from a service file of the session's own, which comes before an installed
# one. The script notes each start; exec keeps its pid.
cat >"$LK_TMP/picker.sh" <<EOF
#!/bin/sh
echo \$\$ >>"$LK_TMP/picker.starts"
exec "$AUTARK_BIN/autark-files-picker" --idle $IDLE_MS >>"$LK_TMP/picker.log" 2>&1
EOF
chmod +x "$LK_TMP/picker.sh"
mkdir -p "$XDG_DATA_HOME/dbus-1/services"
printf '[D-BUS Service]\nName=%s\nExec=%s\n' "$name" "$LK_TMP/picker.sh" >"$XDG_DATA_HOME/dbus-1/services/$name.service"
bus ReloadConfig >/dev/null
# The bus started before Wayfire did: what it starts needs the display, as the user manager's services have it.
export XDG_CURRENT_DESKTOP=wayfire
bus UpdateActivationEnvironment "{'WAYLAND_DISPLAY': '$WAYLAND_DISPLAY', 'XDG_CURRENT_DESKTOP': 'wayfire'}" >/dev/null
starts() { cat "$LK_TMP/picker.starts" 2>/dev/null | wc -l; }

# 1. The frontend.
started=$(now_ms)
XDG_DESKTOP_PORTAL_DIR=$portals "$frontend" -v >"$LK_TMP/frontend.log" 2>&1 &
front=$!
LK_PIDS="$LK_PIDS $front"
until_ok 40 owned org.freedesktop.portal.Desktop || stop "the frontend never took its name"
took=$(($(now_ms) - started))
[ "$(owner org.freedesktop.portal.Desktop)" = "$front" ] || stop "another frontend has the portal's name"
if [ "$took" -lt "$LIMIT_MS" ]; then ok "the frontend was up in $took ms"; else fail "the frontend took $took ms"; fi
grep -q "Using autark.portal for org.freedesktop.impl.portal.FileChooser" "$LK_TMP/frontend.log" &&
  ok "the test folder gives it Autark's chooser" || stop "the frontend did not choose autark.portal"
if [ "$(starts)" = 1 ] && [ "$(owner $name)" = "$(cat "$LK_TMP/picker.starts")" ]; then
  ok "the frontend started the chooser just built"
else
  stop "the chooser was not started by the frontend (starts: $(starts))"
fi

# app MODE: the app asks to open or save in $folder; returns once the dialog has the keyboard. It is over the app.
folder=$HOME/pick
mkdir -p "$folder"
echo 'hello from the file' >"$folder/only.txt"
dialog_up() { [ "$(view $chooser activated)" = True ]; }
app() {
  rm -f "$LK_TMP/app.status"
  asked=$(now_ms)
  # In one step, so that the status is there only when all the app said is.
  (
    "$AUTARK_BIN/examples/portal_app" "$1" "$folder" >"$LK_TMP/app.out" 2>"$LK_TMP/app.log"
    echo $? >"$LK_TMP/app.status.new"
    mv "$LK_TMP/app.status.new" "$LK_TMP/app.status"
  ) &
  until_ok 20 dialog_up || stop "no dialog from the app ($1)"
  ok "the app's $1 dialog was up in $(($(now_ms) - asked)) ms"
  behind=$(view org.autark.test.PortalApp id)
  [ -n "$behind" ] && [ "$(view $chooser parent)" = "$behind" ] && ok "and is over the app's window" ||
    fail "the dialog is not over the app's window (parent $(view $chooser parent), app $behind)"
  sleep 1
}
# answer KEY: presses KEY until the app has its answer: a dialog still listing its folder lets Enter go by.
app_done() { [ -e "$LK_TMP/app.status" ]; }
answer() {
  tries=0
  until app_done; do
    [ $tries -lt 8 ] || stop "$1 did not end the dialog"
    wf key "$1"
    tries=$((tries + 1))
    until_ok 2 app_done || true
  done
  [ "$(cat "$LK_TMP/app.status")" = 0 ] || stop "the app failed"
}
said() {
  if [ "$(cat "$LK_TMP/app.out")" = "$1" ]; then ok "the app got: $1"; else fail "the app said [$(cat "$LK_TMP/app.out")], not [$1]"; fi
}

# 2. Open.
app open
answer KEY_ENTER
said "opened $folder/only.txt: hello from the file"

# 3. Save, with the chooser gone in between.
chooser_gone() { ! owned $name; }
until_ok $((IDLE_MS / 1000 + 10)) chooser_gone || stop "the chooser never left"
ok "the chooser left when nothing was asked of it"
before=$(starts)
app save
[ "$(starts)" -gt "$before" ] && ok "the dialog started it again" || fail "the chooser was not started again"
# The name field has draft selected, up to its extension.
wf type renamed
sleep 0.5
answer KEY_ENTER
said "saved $folder/renamed.txt"
[ "$(cat "$folder/renamed.txt" 2>/dev/null)" = "saved by portal_app" ] && ok "and wrote the file" ||
  fail "renamed.txt does not hold what the app saved"

# 4. A no.
app open
answer KEY_ESC
said dismissed

# 5. The Island. Each button's dialog is asked for from the bar's layer surface.
session_run autark-bar
island=org.autark.Island1
until_ok 20 owned $island || stop "the bar never took $island"
sleep 1
dialog_or_no_bar() { dialog_up || ! owned $island; }
# edge NAME top|bottom: where the view begins or ends, in pixels down the screen.
edge() {
  wf view "$1" 2>/dev/null | python3 -I -c 'import json, sys
g = json.load(sys.stdin)["geometry"]
print(int(g["y"] + (g["height"] if sys.argv[1] == "bottom" else 0)))' "$2" 2>/dev/null
}
# Closed, the Island is the notch in the bar's row; open, its card hangs well below.
card_open() { [ "$(edge autark-island bottom)" -gt 100 ]; }
island_open() {
  gdbus call --session --dest $island --object-path /org/autark/Island --method $island.Open "$1" >/dev/null ||
    stop "the Island did not open $1"
  sleep 1
}
# island_ask PAGE X Y: clicks the button of the open page that asks for a file or folder.
island_ask() {
  wf click "$2" "$3"
  until_ok 20 dialog_or_no_bar || stop "no dialog from the Island's $1 page"
  owned $island || stop "asking from the Island's $1 page ended the bar"
  ok "the Island's $1 page got its dialog"
  sleep 1
  island_ends=$(edge autark-island bottom)
  dialog_begins=$(edge $chooser top)
  [ "$island_ends" -le "$dialog_begins" ] && ok "and the card folded out of its way" ||
    fail "the Island comes down to $island_ends, over the dialog that begins at $dialog_begins"
}
# island_answer KEY: as answer does for the app: presses KEY until the dialog is gone.
dialog_gone() { [ -z "$(view $chooser id)" ]; }
island_answer() {
  tries=0
  until dialog_gone; do
    [ $tries -lt 8 ] || stop "$1 did not end the dialog"
    wf key "$1"
    tries=$((tries + 1))
    until_ok 2 dialog_gone || true
  done
  sleep 1
  owned $island && ok "and the bar is still there" || stop "the bar ended with the dialog"
  card_open && ok "with its card open again" || fail "the card did not come back after the dialog"
  # On the card, so that it stays for what is looked at next.
  wf move 640 100
  sleep 0.5
}
on_shelf() { grep -qF "$folder/only.txt" "$XDG_STATE_HOME/autark/shelf.json" 2>/dev/null; }
pad_has() { grep -qF "$1" "$XDG_STATE_HOME/autark/scratchpad.json" 2>/dev/null; }
dialogs() { wf views | grep -c "^$chooser"; }

# Add files: the dialog starts where the last one was answered, and Enter takes the first file there.
island_open files
island_ask files 850 24
island_answer KEY_ENTER
on_shelf && ok "the file is on the shelf" || fail "only.txt is not on the shelf"
# The tile is selected, another dialog comes and goes, and Delete still has it to delete.
wf key "<ctrl> KEY_A"
sleep 0.5
island_ask files 850 24
island_answer KEY_ESC
wf key KEY_DELETE
sleep 0.5
! on_shelf && ok "what was selected was still selected" || fail "the selection was gone after the dialog"
# The card asked back while its dialog is up does not give a second one.
island_ask files 850 24
wf click 640 16
until_ok 5 card_open || fail "the notch did not bring the card back"
wf click 850 24
sleep 3
[ "$(dialogs)" = 1 ] && ok "a second ask while one is up is let be" || fail "there are $(dialogs) dialogs up"
island_answer KEY_ESC

island_open downloads
island_ask downloads 852 24
island_answer KEY_ESC

# The pad: exported while editing, the keyboard is back in the text; dismissed from the preview, the preview is still up.
island_open scratchpad
wf type one
island_ask scratchpad 846 75
island_answer KEY_ENTER
ls "$folder"/*.md >/dev/null 2>&1 && ok "the pad was exported" || fail "no exported pad in $folder"
wf type two
sleep 1.5
pad_has onetwo && ok "the pad has the keyboard again" || fail "what was typed after the export is not in the pad"
wf key "<ctrl> KEY_ENTER"
sleep 0.5
# "Saved Pad 1.md" is still on the card, for the pointer is on it: the pad's tools are a line further down.
island_ask scratchpad 846 101
island_answer KEY_ESC
wf type three
sleep 1.5
! pad_has three && ok "the preview is still up" || fail "the preview was gone after the dialog: the keys went into the pad"

! grep -qE 'panicked|CRITICAL' "$LK_TMP/picker.log" || fail "the chooser logged: $(grep -E 'panicked|CRITICAL' "$LK_TMP/picker.log" | head -3)"
finished=1

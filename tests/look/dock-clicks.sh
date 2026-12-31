#!/bin/sh
# Clicks one dock icon 20 times with the pointer still, while its window's title changes ten times a second, in a
# private headless desktop, and counts the clicks that worked. Each click on the icon of an app with one window puts the
# window away or brings it back, so a click that worked flips the window's minimised state.
#
#   cargo build -p autark-dock --bins --examples
#   tests/look/dock-clicks.sh [light|dark]     prints "N of 20 clicks worked"; exit 1 unless all did
#
# DOCK=/path/to/autark-dock runs another build of the dock (an older one, to compare). CLICKS=n changes the count.
# Then, with auto-hide on, that the dock stays under its open menu and hides again after it.
# SHOT=file.png then right-clicks the icon and saves a screenshot of its menu there.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

trap 'session_stop' EXIT INT TERM
session_start "${1:-light}"
# One icon, the test window's, in the middle of the bottom edge.
printf 'pinned = []\nmagnify = false\n' >"$HOME/.config/autark/dock.toml"
# An installed app, so its menu has New window and Keep in Dock too.
mkdir -p "$XDG_DATA_HOME/applications"
printf '[Desktop Entry]\nType=Application\nName=Fake Title\nExec=%s\nIcon=application-x-executable\n' \
  "$AUTARK_BIN/examples/fake_title" >"$XDG_DATA_HOME/applications/org.autark.FakeTitle.desktop"
"$AUTARK_BIN/examples/fake_title" >"$LK_TMP/fake_title.log" 2>&1 &
LK_PIDS="$LK_PIDS $!"
python3 -I "$here/wf.py" wait-view FakeTitle 15
if [ -n "${DOCK:-}" ]; then
  "$DOCK" >"$LK_TMP/dock.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
else
  session_run autark-dock
fi
python3 -I "$here/wf.py" wait-view autark-dock 15 || true
sleep 2

LK_WF=$here/wf.py python3 -I - "${CLICKS:-20}" <<'EOF'
import importlib.util, os, sys, time
spec = importlib.util.spec_from_file_location("wf", os.environ["LK_WF"])
wf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wf)

def minimized():
    for view in wf.views():
        if view.get("app-id") == "org.autark.FakeTitle":
            return bool(view.get("minimized"))
    raise SystemExit("the test window is gone")

clicks = int(sys.argv[1])
# The icon: the middle of the screen, just above the dot. The pointer goes there once and stays.
wf.move(640, 758)
time.sleep(1)
worked = 0
for n in range(clicks):
    before = minimized()
    wf.checked(wf.call("stipc/feed_button", {"combo": "BTN_LEFT", "mode": "full"}))
    time.sleep(0.7)
    if minimized() != before:
        worked += 1
print(f"{worked} of {clicks} clicks worked")
sys.exit(0 if worked == clicks else 1)
EOF

# The keyboard: the dock's focus action, then Enter on its icon, puts the window away or brings it back.
was=$(python3 -I "$here/wf.py" call window-rules/list-views | grep -o '"minimized": [a-z]*' | head -n 1)
gapplication action org.autark.Dock focus
sleep 0.5
python3 -I "$here/wf.py" key KEY_ENTER
sleep 1
now=$(python3 -I "$here/wf.py" call window-rules/list-views | grep -o '"minimized": [a-z]*' | head -n 1)
[ "$was" != "$now" ] || {
  echo "dock-clicks.sh: Enter on the focused icon did nothing ($was)" >&2
  exit 1
}
echo "the keyboard opened it"

# The menu: Keep in Dock writes the pin to dock.toml, and Quit closes the window.
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1
# Keep in Dock, above the graphics card's line, which every installed app's menu has.
python3 -I "$here/wf.py" click 640 618
sleep 1
grep -q 'org.autark.FakeTitle.desktop' "$HOME/.config/autark/dock.toml" || {
  echo "dock-clicks.sh: Keep in Dock did not pin the app" >&2
  exit 1
}
echo "Keep in Dock pinned it"

# Auto-hide: the dock stays up while its menu is open, wherever the pointer is, and the menu stays with it; once the
# menu is closed it hides again. A line of the menu that still works is a menu, and so a dock, that stayed.
pinned() {
  grep -q 'org.autark.FakeTitle.desktop' "$HOME/.config/autark/dock.toml"
}
# Brings the hidden dock up from the screen's edge and opens the icon's menu.
open_menu() {
  # Twice, as a mouse moves: after a menu GTK may still hold the pointer to be on the dock, and then tells the dock
  # only of its movement, not of its arrival.
  python3 -I "$here/wf.py" move 639 799
  python3 -I "$here/wf.py" move 640 799
  sleep 1
  python3 -I "$here/wf.py" move 640 758
  sleep 0.5
  python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
  sleep 1
}
# Keep in Dock, or Remove from Dock: the same line.
pick_pin() {
  python3 -I "$here/wf.py" click 640 618
  sleep 1.5
}
printf 'autohide = true\n' >>"$HOME/.config/autark/dock.toml"
sleep 1.5
open_menu
python3 -I "$here/wf.py" move 640 650
sleep 1.5
pick_pin
if pinned; then
  echo "dock-clicks.sh: the menu did not survive the pointer going into it on a hiding dock" >&2
  exit 1
fi
echo "the menu stayed with the pointer in it"
# Its line was picked with the pointer off the dock, so the dock has gone: the icon's place takes no click.
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1
pick_pin
if pinned; then
  echo "dock-clicks.sh: the dock did not hide once its menu was closed" >&2
  exit 1
fi
echo "the dock hid once the menu was closed"
open_menu
python3 -I "$here/wf.py" move 200 200
sleep 1.5
pick_pin
pinned || {
  echo "dock-clicks.sh: the menu did not survive the pointer leaving a hiding dock" >&2
  exit 1
}
echo "the menu stayed with the pointer off the dock"
# A change of look lays the dock out again, which must not take it from under its menu either.
cp "$HOME/.config/autark/theme.toml" "$LK_TMP/theme.toml"
other=dark
[ "${1:-light}" = light ] || other=light
open_menu
python3 -I "$here/wf.py" move 200 200
sed -i "s/^theme = .*/theme = \"$other\"/" "$HOME/.config/autark/theme.toml"
sleep 1.5
pick_pin
if pinned; then
  echo "dock-clicks.sh: the menu did not survive a change of look on a hiding dock" >&2
  exit 1
fi
echo "the menu stayed through a change of look"
cp "$LK_TMP/theme.toml" "$HOME/.config/autark/theme.toml"
# A line that leaves the dock's own file alone (the window's, at the top) lets the dock go too.
open_menu
python3 -I "$here/wf.py" click 640 540
sleep 1.5
was=no
! pinned || was=yes
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1
pick_pin
now=no
! pinned || now=yes
[ "$was" = "$now" ] || {
  echo "dock-clicks.sh: the dock did not hide once a window was picked from its menu" >&2
  exit 1
}
echo "the dock hid once a window was picked"
# Closed by a click on its own icon, the menu leaves the pointer on the dock, which stays.
open_menu
python3 -I "$here/wf.py" click 640 758
sleep 1.5
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1
was=no
! pinned || was=yes
pick_pin
now=no
! pinned || now=yes
[ "$was" != "$now" ] || {
  echo "dock-clicks.sh: the dock hid under the pointer once its menu was closed" >&2
  exit 1
}
echo "the dock stayed under the pointer once its menu was closed"
sed -i '/^autohide/d' "$HOME/.config/autark/dock.toml"
sleep 1.5

if [ -n "${SHOT:-}" ]; then
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1.5
"$AUTARK_BIN/autark-shot" screen >"$LK_TMP/autark-shot.log" 2>&1 &
shot=$!
LK_PIDS="$LK_PIDS $shot"
i=0
while [ $i -lt 100 ]; do
  file=$(find "$HOME/Pictures/Screenshots" -maxdepth 1 -name '*.png' -size +0 2>/dev/null | head -n 1)
  [ -z "$file" ] || break
  sleep 0.1
  i=$((i + 1))
done
[ -n "$file" ] || { echo "dock-clicks.sh: autark-shot saved nothing" >&2; exit 1; }
sleep 0.5
cp "$file" "$SHOT"
echo "$SHOT"
# It stays a while for its thumbnail, which would take the next clicks.
kill "$shot" 2>/dev/null || true
else
python3 -I "$here/wf.py" click 640 758 BTN_RIGHT
sleep 1
fi

python3 -I "$here/wf.py" click 640 690
sleep 1.5
if python3 -I "$here/wf.py" views | grep -q org.autark.FakeTitle; then
  echo "dock-clicks.sh: Quit left the window open" >&2
  exit 1
fi
echo "Quit closed the window"

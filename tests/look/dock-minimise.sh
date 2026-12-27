#!/bin/sh
# Minimises and restores windows, slowed down, in a private headless desktop, and works out from a picture taken on the
# way where each one is going: that has to be its icon in the dock, so a click there has to bring it back.
#
#   cargo build -p autark-dock -p autark-shot
#   tests/look/dock-minimise.sh [light|dark]     prints a line per case; exit 1 if a window goes anywhere else
#
# With the dock shown, hidden and on the left; for an app with two windows, one opened after the dock, and one on a second,
# larger monitor, where the dock isn't (the middle of that monitor's bottom edge). The dock starts hidden, so the first two are aimed at icons it
# has never drawn. The animation is zoom, not data/wayfire/animate.ini's squeezimize: both go to the place the dock gives,
# and zoom moves in a straight line, which a picture can be measured by. DOCK=/path/to/autark-dock runs another build of
# the dock. Needs foot, and takes the installed autark-shot if it is not built here.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

trap 'session_stop; rm -f "${ini:-}"' EXIT
trap 'exit 130' INT TERM
command -v foot >/dev/null || { echo "dock-minimise.sh: needs foot" >&2; exit 1; }
ini=$(mktemp /tmp/lk-ini.XXXXXX)
{
  printf '[core]\nplugins = place ipc ipc-rules stipc animate foreign-toplevel wm-actions\n'
  printf 'preferred_decoration_mode = client\n\n[output:HEADLESS-1]\nmode = 1280x800@60000\nposition = 0,0\n\n'
  printf '[output:HEADLESS-2]\nmode = 1600x1000@60000\nposition = 1280,0\n\n'
  printf '[animate]\nminimize_animation = zoom\nduration = 1600ms\n'
} >"$ini"
export WLR_HEADLESS_OUTPUTS=2
WAYFIRE_INI=$ini session_start "${1:-dark}"
# No icon grows under the pointer, so each is where it was when the window went.
printf 'pinned = []\nmagnify = false\nsize = 52\nautohide = true\n' >"$HOME/.config/autark/dock.toml"
printf 'effects = false\n' >"$HOME/.config/autark/sound.toml"
mkdir -p "$XDG_STATE_HOME/autark"
printf 'thumbnail = false\n' >"$XDG_STATE_HOME/autark/shot.toml"

# The dock and the windows open on the monitor the pointer is on.
python3 -I "$here/wf.py" move 640 40
# open_window APP_ID TITLE
open_window() {
  session_run foot --app-id "$1" --title "$2" --window-size-pixels=600x360 -o colors-dark.background=d23c8c \
    sh -c 'sleep 600'
  session_wait_view "$2" 15
}
open_window look.one 'one, first'
open_window look.two two
open_window look.three three
open_window look.one 'one, second'
if [ -n "${DOCK:-}" ]; then
  "$DOCK" >"$LK_TMP/dock.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
else
  session_run autark-dock
fi
session_wait_view autark-dock 15
sleep 1
open_window look.late late
sleep 1

shot=$AUTARK_BIN/autark-shot
[ -x "$shot" ] || shot=autark-shot
LK_LOOK=$here LK_SHOT=$shot python3 -I - <<'EOF'
import importlib.util, os, pathlib, subprocess, sys, time

def load(name):
    spec = importlib.util.spec_from_file_location(name, os.path.join(os.environ["LK_LOOK"], name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

wf, measure = load("wf"), load("measure")
SIZE = 52
SLOW = 1.6
home = pathlib.Path(os.environ["HOME"])
failed = []

def shoot(width=1280):
    """A picture of the monitor that is this wide."""
    folder = home / "Pictures/Screenshots"
    before = set(folder.glob("*.png"))
    subprocess.run([os.environ["LK_SHOT"], "screen"], capture_output=True, timeout=20, check=True)
    pictures = []
    for file in set(folder.glob("*.png")) - before:
        pictures.append(measure.read_png(str(file)))
        file.unlink()
    return next(picture for picture in pictures if picture.width == width)

def set_minimized(view, state):
    wf.checked(wf.call("wm-actions/set-minimized", {"view_id": view["id"], "state": state}))

def heading(view, frame, empty):
    """Where the window in the frame shrinks to, or None if it isn't on its way anywhere: its middle moves from its own
    place to that one as its size goes from its own to the icon's."""
    box = view["geometry"]
    # Every other pixel is enough. The window is the only thing that is not in the picture without it.
    seen = [(x, y) for y in range(0, frame.height, 2) for x in range(0, frame.width, 2)
            if measure.distance(frame.get(x, y), empty.get(x, y)) > 12]
    if not seen:
        return None
    left, right = min(x for x, _ in seen), max(x for x, _ in seen) + 2
    top, bottom = min(y for _, y in seen), max(y for _, y in seen) + 2
    last = min(SIZE / box["width"], SIZE / box["height"])
    done = (1 - (right - left) / box["width"]) / (1 - last)
    if done < 0.2:
        return None
    middle = (box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    return tuple(round(at + (now - at) / done) for at, now in
                 zip(middle, ((left + right) / 2, (top + bottom) / 2)))

def near(a, b, by):
    return a is not None and b is not None and all(abs(p - q) <= by for p, q in zip(a, b))

def goes(title, monitor=("HEADLESS-1", 1280)):
    """Minimises and restores the window on that monitor; gives where on it the window went and where it came from, with it
    minimised again."""
    name, width = monitor
    output = next(o["id"] for o in wf.call("window-rules/list-outputs", {}) if o["name"] == name)
    view = wf.find_view(title)
    wf.checked(wf.call("window-rules/configure-view", {"id": view["id"], "output_id": output, "geometry": {"x": 640, "y": 90, "width": 600, "height": 360}}))
    set_minimized(view, False)
    time.sleep(SLOW + 0.4)
    view = wf.find_view(title)
    set_minimized(view, True)
    time.sleep(SLOW * 0.35)
    going = shoot(width)
    time.sleep(SLOW)
    empty = shoot(width)
    set_minimized(view, False)
    time.sleep(SLOW * 0.25)
    coming = shoot(width)
    time.sleep(SLOW)
    set_minimized(view, True)
    time.sleep(SLOW + 0.4)
    return heading(view, going, empty), heading(view, coming, empty)

def report(case, title, ok, to, back):
    print(f"{'ok  ' if ok else 'FAIL'} {case}: {title!r} goes to {to} and comes from {back}")
    if not ok:
        failed.append(title)

def check_icon(case, title, reveal=None):
    """The window goes into something that brings it back when clicked: its icon."""
    to, back = goes(title)
    ok = near(to, back, 12)
    if ok:
        if reveal:
            wf.move(*reveal)
            time.sleep(1)
        wf.click(*to)
        time.sleep(0.5)
        wf.move(640, 40)
        time.sleep(SLOW + 0.4)
        ok = not wf.find_view(title)["minimized"]
        set_minimized(wf.find_view(title), True)
        time.sleep(SLOW + 0.4)
    report(case, title, ok, to, back)
    return to

def configure(line):
    file = home / ".config/autark/dock.toml"
    file.write_text("pinned = []\nmagnify = false\nsize = 52\n" + line)
    time.sleep(2)

for view in wf.views():
    if view.get("app-id") != "autark-dock" and view.get("role") == "toplevel":
        set_minimized(view, True)
time.sleep(SLOW + 0.5)
wf.move(640, 40)

# Hidden since it started, the dock has never drawn its icons, nor the one of the window opened since.
unseen = {title: goes(title) for title in ("two", "late")}
# The first time a dock that started hidden comes out, clicks still pass through it; so it comes out once before any.
wf.move(640, 799)
time.sleep(1)
wf.move(640, 40)
time.sleep(1.5)
configure("")
for title, (to, back) in unseen.items():
    shown = check_icon("dock shown", title)
    report("dock never shown yet", title, title not in failed and near(to, shown, 6) and near(back, to, 12), to, back)
# Both windows of an app share its icon. A click there brings the first one up, so only that one is clicked.
first = check_icon("two windows, one icon", "one, first")
to, back = goes("one, second")
report("two windows, one icon", "one, second", "one, first" not in failed and near(to, back, 12) and near(to, first, 6), to, back)
to, back = goes("late", ("HEADLESS-2", 1600))
report("on the other monitor", "late", near(to, (800, 1000 - SIZE // 2), 12) and near(back, to, 12), to, back)
shown = check_icon("dock shown", "three")
configure("autohide = true\n")
to = check_icon("dock hidden", "three", reveal=(640, 799))
if not near(to, shown, 6):
    print(f"FAIL dock hidden: 'three' goes to {to}, not to where the shown dock has its icon, {shown}")
    failed.append("three")
configure('position = "left"\n')
to = check_icon("dock on the left", "three")
if to is None or to[0] > 100:
    failed.append("three")
if failed:
    sys.exit(f"dock-minimise.sh: {len(failed)} did not go into their place in the dock")
print("every window goes into its place in the dock and comes back out of it")
EOF

#!/bin/sh
# Checks what a [blur] section blurs, on a striped wallpaper. Run: tests/look/test_blur.sh [blur.ini]
#
# The same private desktop is shot twice, with the section (default data/wayfire/blur.ini) and with BLUR=0. Under what
# the rule names, the stripes lose 80 % of their contrast or more: the bar, a bar panel, an app menu, an org.autark.*
# app window and an overlay. Under what it leaves out they keep it: another app's window, and overlays named as the
# Island and the two catchers of outside clicks are. The last five are stand-ins (foot, and a see-through layer
# surface), because the real ones are opaque or fully clear where the stripes would show. The bar panel is the Control
# Center, made see-through by a gtk.css of the private HOME, so that the check holds while it is solid. It is opened
# and never clicked in: its switches are the real computer's.
#
# Needs what shoot.sh needs, foot, libgtk4-layer-shell, and `cargo build` of autark-wallpaper, -bar, -files and -shot.
# KEEP=1 keeps the two sessions' folders (logs, menu.png, panel.png).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"
rule=${1:-$LK_REPO/data/wayfire/blur.ini}

fail() {
  echo "test_blur.sh: FAIL: $*" >&2
  exit 1
}

for bin in autark-wallpaper autark-bar autark-files autark-shot; do
  [ -x "$AUTARK_BIN/$bin" ] || fail "no $AUTARK_BIN/$bin (cargo build first)"
done
[ -f "$rule" ] || fail "no $rule"

work=$(mktemp -d /tmp/lk-blur.XXXXXX)
trap 'session_stop; rm -rf "$work"' EXIT INT TERM
wf() { python3 -I "$here/wf.py" "$@"; }

# A see-through layer surface on the overlay layer: mock_layer.py NAMESPACE X Y, 150x150, 60 % solid.
cat >"$work/mock_layer.py" <<'EOF'
import ctypes as c, sys

# The layer-shell library has to be loaded before GTK brings in libwayland.
shell = c.CDLL("libgtk4-layer-shell.so.0", mode=c.RTLD_GLOBAL)
gtk = c.CDLL("libgtk-4.so.1", mode=c.RTLD_GLOBAL)
glib = c.CDLL("libglib-2.0.so.0")
for f in (gtk.gtk_window_new, gtk.gtk_css_provider_new, gtk.gdk_display_get_default, glib.g_main_loop_new):
    f.restype = c.c_void_p
name, x, y = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
gtk.gtk_init()
window = c.c_void_p(gtk.gtk_window_new())
shell.gtk_layer_init_for_window(window)
shell.gtk_layer_set_namespace(window, name.encode())
shell.gtk_layer_set_layer(window, 3)  # overlay
shell.gtk_layer_set_exclusive_zone(window, -1)
for edge, margin in ((0, x), (2, y)):  # left, top
    shell.gtk_layer_set_anchor(window, edge, 1)
    shell.gtk_layer_set_margin(window, edge, margin)
gtk.gtk_widget_set_size_request(window, 150, 150)
css = c.c_void_p(gtk.gtk_css_provider_new())
gtk.gtk_css_provider_load_from_string(css, b"window { background: rgba(128, 128, 128, 0.6); }")
gtk.gtk_style_context_add_provider_for_display(c.c_void_p(gtk.gdk_display_get_default()), css, 800)
gtk.gtk_window_present(window)
glib.g_main_loop_run(c.c_void_p(glib.g_main_loop_new(None, 0)))
EOF

shot() { # FILE
  rm -f "$HOME"/Pictures/Screenshots/*.png
  "$AUTARK_BIN/autark-shot" screen >"$LK_TMP/autark-shot.log" 2>&1 &
  lk_shot=$!
  i=0
  until [ -n "$(find "$HOME/Pictures/Screenshots" -name '*.png' -size +0 2>/dev/null)" ]; do
    i=$((i + 1))
    [ $i -lt 100 ] || fail "autark-shot saved nothing (see $LK_TMP/autark-shot.log)"
    sleep 0.1
  done
  sleep 0.2
  kill "$lk_shot" 2>/dev/null || true
  mv "$HOME"/Pictures/Screenshots/*.png "$1"
}

window_at() { # APP_ID X Y
  foot --app-id "$1" -o colors-dark.alpha=0.6 -o colors-light.alpha=0.6 -w 400x300 sleep 600 >"$LK_TMP/$1.log" 2>&1 &
  LK_PIDS="$LK_PIDS $!"
  session_wait_view "$1" || fail "no window $1 (see $LK_TMP/$1.log)"
  wf place "$1" "$2" "$3" 400 300
}

# A view's geometry as "x y width height": the first whose app-id has TEXT, or with "popup", the one that is open.
geometry() {
  wf call window-rules/list-views | python3 -I -c 'import json, sys
want = sys.argv[1]
for v in json.load(sys.stdin):
    if (v["type"] == "unmanaged") if want == "popup" else (want in v["app-id"]):
        print(*(int(v["geometry"][k]) for k in ("x", "y", "width", "height")))
        break
else:
    sys.exit("no %s is up" % want)' "$1"
}

# The stripes' contrast (luma range) in each region of the two pictures, one "name<TAB>range" line each. A popup's
# geometry has its shadow's margin around it, so its region is in the padding inside that: at the menu's foot and at
# the panel's head.
measure() {
  python3 -I - "$here" "$LK_TMP/menu.png" "$LK_TMP/panel.png" "$files" "$menu" "$panel" <<'EOF'
import sys

sys.path.insert(0, sys.argv[1])
import measure

menu_shot, panel_shot = measure.read_png(sys.argv[2]), measure.read_png(sys.argv[3])
fx, fy, fw, fh = map(int, sys.argv[4].split())
mx, my, mw, mh = map(int, sys.argv[5].split())
px, py, pw, ph = map(int, sys.argv[6].split())
menu = menu_shot
for name, picture, region in (
    ("bar", menu, (400, 4, 64, 12)),
    ("bar-panel", panel_shot, (px + pw // 2 - 32, py + 30, 64, 4)),
    ("app-menu", menu, (mx + mw // 2 - 32, my + mh - 62, 64, 4)),
    ("files-window", menu, (fx + 130, fy + fh - 100, 64, 8)),
    ("app-window", menu, (100, 250, 64, 8)),
    ("overlay", menu, (1730, 750, 64, 8)),
    ("other-app", menu, (100, 600, 64, 8)),
    ("island", menu, (1530, 550, 64, 8)),
    ("outside", menu, (1530, 750, 64, 8)),
    ("island-outside", menu, (1730, 550, 64, 8)),
):
    print(name, measure.luma_range(picture, region), sep="\t")
EOF
}

run() { # NAME, with BLUR and BLUR_INI set
  SIZE=1920x1080
  LOOK=frost
  session_start light
  mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
  echo 'popover.panel > contents { background: rgba(255, 255, 255, 0.6); }' >"$XDG_CONFIG_HOME/gtk-4.0/gtk.css"
  python3 -I "$here/measure.py" stripes "$LK_TMP/stripes.png" --width 1920 --height 1080
  printf 'wallpaper = "%s"\n' "$LK_TMP/stripes.png" >>"$XDG_CONFIG_HOME/autark/theme.toml"
  session_run autark-wallpaper
  session_wait_view autark-wallpaper || fail "no wallpaper"
  session_run autark-bar
  session_wait_view autark-bar || fail "no bar"
  window_at org.autark.Mock 40 100
  window_at com.example.Mock 40 450
  for mock in 'autark-island 1500 500' 'autark-outside 1500 700' 'autark-island-outside 1700 500' 'autark-mock 1700 700'; do
    # shellcheck disable=SC2086 # name, x and y
    python3 -I "$work/mock_layer.py" $mock >"$LK_TMP/${mock%% *}.mock.log" 2>&1 &
    LK_PIDS="$LK_PIDS $!"
  done
  session_run autark-files
  session_wait_view org.autark.Files || fail "no Files window"
  # Small enough for its menu to reach past its foot (Wayfire takes the size; where it is, is read back).
  wf place org.autark.Files 600 100 800 460
  sleep 2
  files=$(geometry org.autark.Files)
  # Right-click near the foot of the Files window: its menu hangs below the window, over the stripes.
  # shellcheck disable=SC2086 # x, y, width and height
  set -- "$1" $files
  wf click $(($2 + 640)) $(($3 + $5 - 40)) BTN_RIGHT
  sleep 1.5
  menu=$(geometry popup)
  shot "$LK_TMP/menu.png"
  [ "$1" != blur ] || wf call window-rules/list-views | python3 -I -c 'import json, sys
for v in json.load(sys.stdin):
    print("  view %-24s type %s" % (v["app-id"] or "(popup)", v["type"]))'
  wf key KEY_ESC
  sleep 0.5
  # The Control Center's button.
  wf click 1762 12
  sleep 1.5
  panel=$(geometry popup)
  shot "$LK_TMP/panel.png"
  measure >"$work/$1.tsv"
  session_stop
  [ -z "$LK_LEFT" ] || fail "left running: $LK_LEFT"
}

BLUR_INI=$rule
BLUR=1
run blur
BLUR=0
run off

failed=0
printf '  %-16s %8s %8s\n' region BLUR=0 "with rule"
for name in bar bar-panel app-menu files-window app-window overlay other-app island outside island-outside; do
  off=$(awk -v n="$name" '$1 == n { print $2 }' "$work/off.tsv")
  on=$(awk -v n="$name" '$1 == n { print $2 }' "$work/blur.tsv")
  printf '  %-16s %8s %8s\n' "$name" "$off" "$on"
  case $name in
    other-app | island | outside | island-outside) want="kept" ok=$((on * 10 >= off * 8)) ;;
    *) want="down 80 %" ok=$((on * 10 <= off * 2)) ;;
  esac
  # Without blur the stripes have to show there at all, or the region proves nothing.
  if [ "$off" -lt 6 ]; then
    echo "test_blur.sh: FAIL: $name shows no stripes with BLUR=0 (range $off)" >&2
    failed=1
  elif [ "$ok" != 1 ]; then
    echo "test_blur.sh: FAIL: $name: contrast $off without blur, $on with the rule; it should be $want" >&2
    failed=1
  fi
done
[ $failed = 0 ] || exit 1
echo "test_blur.sh: ok"

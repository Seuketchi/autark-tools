# shellcheck shell=sh
# A widget's menu, by a right click: on the desktop a size, Edit widgets and Remove, each in widgets.toml or on
# screen; a click elsewhere only closes it; bare desktop keeps the wallpaper's menu. In edit mode the same without
# Edit widgets, and Escape closes it before it leaves. The shot is the design's desktop-widget-menu.
holds() {
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    grep -qF "{ $1 }" "$XDG_STATE_HOME/autark/widgets.toml" && return 0
    sleep 0.2
  done
  echo "no '$1' in:"
  cat "$XDG_STATE_HOME/autark/widgets.toml"
  return 1
}

file() {
  echo "$XDG_STATE_HOME/autark/widgets.toml"
}

# right X Y, then click X2 Y2: the menu opened at the first, and what lies at the second pressed.
right() {
  wf click "$1" "$2" BTN_RIGHT && sleep 0.8
}

press() {
  wf click "$1" "$2" && sleep 0.8
}

editing() {
  wf view autark-widgets-edit >/dev/null 2>&1
}

# Resources, medium, at 416..768 by 424..592: the menu opens at the pointer, its lines 28 high from 20 below.
desktop() {
  cp "$(file)" "$HOME/widgets.before" &&
    right 636 536 && press 1000 900 && cmp -s "$(file)" "$HOME/widgets.before" &&
    # Gone: where Large was is the desktop now.
    press 694 613 && cmp -s "$(file)" "$HOME/widgets.before" &&
    right 636 536 && press 694 613 &&
    holds 'kind = "resources", size = "large", column = 2, row = 2' &&
    right 636 536 && press 702 678 &&
    sleep 0.4 && ! grep -q 'kind = "resources"' "$(file)" &&
    # The battery's menu: Edit widgets.
    right 224 508 && press 306 622 && sleep 1 && editing &&
    wf key KEY_ESC && sleep 1 && ! editing
}

# The wallpaper's menu opens above a pointer this low; its second line switches the widgets.
bare() {
  right 960 700 && press 1093 760 && sleep 0.4 && grep -q '^desktop = false' "$(file)" &&
    cp "$HOME/widgets.before" "$(file)" && sleep 1.5
}

# An open menu goes on a lock, and when its widget comes to another size from elsewhere: where Large was, nothing
# is chosen.
goes() {
  right 636 536 && locked true && sleep 1 && locked false && sleep 1 && press 694 613 &&
    cmp -s "$(file)" "$HOME/widgets.before" &&
    right 636 536 && sed -i '/"resources"/s/"medium"/"small"/' "$(file)" && sleep 1.5 && press 694 613 &&
    holds 'kind = "resources", size = "small", column = 2, row = 2' &&
    cp "$HOME/widgets.before" "$(file)" && sleep 1.5
}

edit_widgets() {
  gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications \
    --method org.autark.Notifications1.EditWidgets >/dev/null &&
    session_wait_view autark-widgets-edit 10 &&
    sleep 1
}

# Edit mode asked for from elsewhere with a menu open on the desktop: it gets its keys, and the desktop's menu works
# again after it.
over_a_menu() {
  right 636 536 && edit_widgets && wf key KEY_ESC && sleep 1 && ! editing &&
    right 636 536 && press 694 557 &&
    holds 'kind = "resources", size = "small", column = 2, row = 2' &&
    cp "$HOME/widgets.before" "$(file)" && sleep 1.5
}

in_edit_mode() {
  edit_widgets &&
    right 636 536 && wf key KEY_ESC && sleep 0.6 && editing &&
    right 636 536 && press 694 557 &&
    holds 'kind = "resources", size = "small", column = 2, row = 2' &&
    # Remove has Edit widgets' place here.
    right 500 508 && press 558 622 &&
    sleep 0.4 && ! grep -q 'kind = "resources"' "$(file)" &&
    wf key KEY_ESC && sleep 1 && ! editing &&
    cp "$HOME/widgets.before" "$(file)" && sleep 1.5
}

after='desktop && echo "ok: desktop" && bare && echo "ok: bare desktop" && over_a_menu && echo "ok: over a menu" && goes && echo "ok: goes" && in_edit_mode && echo "ok: in edit mode" && right 636 536'

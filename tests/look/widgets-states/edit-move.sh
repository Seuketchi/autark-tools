# shellcheck shell=sh
# Dragging in edit mode: a widget ends on the place it is let go over, one let go over a taken place goes back, one is
# dragged out of the gallery, the bottom row is reached past the gallery, a change from elsewhere waits until the hand
# is empty, and Escape still leaves with something in it. The shot is the design's edit-move: the weather held over a
# free place.
edit_widgets() {
  gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications \
    --method org.autark.Notifications1.EditWidgets >/dev/null &&
    session_wait_view autark-widgets-edit 10 &&
    sleep 1
}

# holds LINE: widgets.toml comes to have it; it is written after the screen has the change.
holds() {
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    grep -qF "{ $1 }" "$XDG_STATE_HOME/autark/widgets.toml" && return 0
    sleep 0.2
  done
  echo "no '$1' in:"
  cat "$XDG_STATE_HOME/autark/widgets.toml"
  return 1
}

# drag X1 Y1 X2 Y2: from one to the other with the button down, and time to draw again.
drag() {
  wf drag "$@" && sleep 0.8
}

grab() {
  wf move "$1" "$2" && sleep 0.3 && wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "press"}' >/dev/null && sleep 0.2
}

let_go() {
  wf call stipc/feed_button '{"combo": "BTN_LEFT", "mode": "release"}' >/dev/null && sleep 0.8
}

file() {
  echo "$XDG_STATE_HOME/autark/widgets.toml"
}

# The weather's places: home (500, 324), the fifth of the top row (884, 140), the fourth of the bottom one (684, 876).
moves() {
  edit_widgets && cp "$(file)" "$HOME/widgets.before" &&
    drag 500 324 884 162 &&
    holds 'kind = "weather", size = "small", column = 4, row = 0' &&
    # Over the clock.
    cp "$(file)" "$HOME/widgets.moved" && drag 884 140 224 232 &&
    cmp -s "$(file)" "$HOME/widgets.moved" &&
    # It is where it was: this takes it from there.
    drag 884 140 684 876 &&
    holds 'kind = "weather", size = "small", column = 3, row = 4' &&
    # The gallery stays down under the widget just dropped there, until bare grid lets it go.
    wf click 1200 300 && sleep 0.6 &&
    # The Manor's half, and its fridge dragged out to the fifth place of the third row.
    wf click 1015 826 && sleep 0.6 && drag 868 938 884 508 &&
    holds 'kind = "manor-fridge", size = "small", column = 4, row = 2'
}

# Hidden elsewhere while the weather is held: both the hiding and the drop hold.
meanwhile() {
  # The button steps the gallery down, off the weather.
  wf click 1409 826 && sleep 0.6 && grab 684 876 && wf move 884 400 && sleep 0.3 && wf move 884 140 && sleep 0.3 &&
    sed -i 's/^hidden = .*/hidden = ["battery"]/' "$(file)" && grep -q '^hidden = \["battery"\]' "$(file)" &&
    sleep 0.6 && let_go &&
    holds 'kind = "weather", size = "small", column = 4, row = 0' &&
    grep -q '^hidden = \["battery"\]' "$(file)"
}

escape() {
  cp "$(file)" "$HOME/widgets.moved" &&
    grab 884 140 && wf move 900 300 && sleep 0.3 && wf key KEY_ESC && sleep 1 &&
    ! wf view autark-widgets-edit >/dev/null 2>&1 && let_go &&
    cmp -s "$(file)" "$HOME/widgets.moved"
}

held() {
  cp "$HOME/widgets.before" "$(file)" && sleep 1 && edit_widgets &&
    grab 500 324 && wf move 700 250 && sleep 0.3 && wf move 884 162 && sleep 0.3
}

after='moves && echo "ok: moves" && meanwhile && echo "ok: meanwhile" && escape && echo "ok: escape" && held'

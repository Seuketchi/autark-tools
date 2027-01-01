# shellcheck shell=sh
# Sizing in edit mode, with the motion on: the resources' corner pulled out and in, the size buttons, the meal pulled
# past the largest it has. The shot is the design's edit-size: resources medium and picked, over the Manor's half.
before='printf "[Settings]\ngtk-enable-animations=true\ngtk-cursor-blink=false\n" >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"'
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

# The resources' place is the third of the third row; their corner is 10 px in from the bottom right of the card.
sizes() {
  edit_widgets &&
    drag 758 582 758 770 &&
    holds 'kind = "resources", size = "large", column = 2, row = 2' &&
    drag 758 766 500 500 &&
    holds 'kind = "resources", size = "small", column = 2, row = 2' &&
    # The buttons under a small one are below it, clear of the corner: Medium.
    wf click 500 508 && sleep 0.5 && wf click 500 616 && sleep 0.8 &&
    holds 'kind = "resources", size = "medium", column = 2, row = 2' &&
    # The meal has no large size.
    drag 1678 766 1900 900 &&
    holds 'kind = "manor-meal", size = "medium", column = 8, row = 3'
}

# While they glide to their places the minus is not to be seen, and takes no press.
unseen() {
  wf click 592 508 && sleep 0.5 && wf click 650 596 && sleep 0.1 && wf click 416 424 && sleep 1.5 &&
    holds 'kind = "resources", size = "large", column = 2, row = 2' &&
    wf click 592 780 && sleep 0.8 &&
    holds 'kind = "resources", size = "medium", column = 2, row = 2'
}

pose() {
  # The meal back to small for the design's picture, the Manor's half, and the resources picked.
  drag 1862 766 1600 700 && holds 'kind = "manor-meal", size = "small", column = 8, row = 3' &&
    wf click 1015 826 && sleep 0.6 && wf click 592 508 && sleep 0.5
}

after='sizes && echo "ok: sizes" && unseen && echo "ok: unseen" && pose'

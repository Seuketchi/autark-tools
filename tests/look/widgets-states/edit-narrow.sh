# shellcheck shell=sh
# Edit mode on a 1280 x 780 screen, six places by three, with more saved than fits: what is not drawn is not ticked and
# can be added where a small one fits, and what has no room says so. The shot is the gallery after such a refusal.
size=1280x780
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
weather = true
layout = [
  { kind = "clock", size = "large", column = 0, row = 0 },
  { kind = "manor-coming-up", size = "large", column = 2, row = 0 },
  { kind = "weather", size = "large", column = 4, row = 0 },
  { kind = "battery", size = "medium", column = 0, row = 2 },
  { kind = "resources", size = "medium", column = 2, row = 2 },
  { kind = "manor-meal", size = "small", column = 4, row = 2 },
  { kind = "note", size = "large", column = 8, row = 0 },
]
EOF'
edit_widgets() {
  gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications \
    --method org.autark.Notifications1.EditWidgets >/dev/null &&
    session_wait_view autark-widgets-edit 10 &&
    sleep 1
}

# press KEY...: each, with time to draw again.
press() {
  for key in "$@"; do
    wf key "$key" && sleep 0.4 || return 1
  done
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

back='<shift> KEY_TAB'

# The pinned note is saved large, which has no room: its preview is the gallery's last, before Hide and Done. Then the note's
# larger size, and the Manor's first preview, are refused.
no_room() {
  edit_widgets && press "$back" "$back" "$back" KEY_ENTER &&
    holds 'kind = "note", size = "small", column = 5, row = 2' &&
    sleep 1 && cp "$XDG_STATE_HOME/autark/widgets.toml" "$HOME/widgets.full" &&
    # Medium; then on to the Manor half and its first preview.
    press KEY_TAB KEY_TAB KEY_ENTER KEY_TAB KEY_TAB KEY_TAB KEY_ENTER KEY_TAB KEY_ENTER &&
    sleep 1 && cmp "$XDG_STATE_HOME/autark/widgets.toml" "$HOME/widgets.full"
}
after=no_room

# shellcheck shell=sh
# What edit mode says aloud, heard on the accessibility bus: a refusal, a move, a size and a removal. The other states
# have no such bus, where GTK 4.22 crashes on an announcement, so they are the check that none is made there.
before='/usr/libexec/at-spi-bus-launcher --launch-immediately >"$HOME/atspi" 2>&1 & sleep 1
cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "battery", size = "small", column = 0, row = 0 },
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

listen() {
  address=$(gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus --method org.a11y.Bus.GetAddress |
    sed "s/^('//; s/',)\$//")
  dbus-monitor --address "$address" >"$HOME/heard" 2>&1 &
  sleep 1
}

back='<shift> KEY_TAB'

heard() {
  listen && edit_widgets &&
    press KEY_TAB KEY_LEFT KEY_RIGHT KEY_TAB KEY_TAB KEY_ENTER "$back" "$back" KEY_DELETE &&
    sleep 1 &&
    grep -A8 'member=Announcement' "$HOME/heard" | sed -n 's/.*variant *string "\(.*\)"/\1/p' >"$HOME/said" &&
    printf '%s\n' 'No room that way.' 'Battery, Small, column 2, row 1' 'Battery, Medium, column 2, row 1' \
      'Battery removed' >"$HOME/wanted" &&
    cmp -s "$HOME/said" "$HOME/wanted" || { echo "said:"; cat "$HOME/said"; return 1; }
}
after=heard

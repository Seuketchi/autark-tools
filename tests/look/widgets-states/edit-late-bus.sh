# shellcheck shell=sh
# The accessibility bus comes only after notifyd has started, as when a screen reader is switched on in a session:
# GTK 4.22 looked once and found none, and crashes if asked to announce. Edit mode has a removal to say.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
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

late_bus() {
  /usr/libexec/at-spi-bus-launcher --launch-immediately >"$HOME/atspi" 2>&1 &
  gdbus wait --session --timeout 10 org.a11y.Bus &&
    edit_widgets && press KEY_TAB KEY_DELETE && sleep 1 || return 1
  kill -0 "$notifyd" 2>/dev/null || { echo "notifyd stopped: $(tail -n 5 "$LK_TMP/autark-notifyd.log")"; return 1; }
  grep -q battery "$XDG_STATE_HOME/autark/widgets.toml" && { echo "nothing was removed"; return 1; }
  echo "ok: a late bus"
}
after=late_bus

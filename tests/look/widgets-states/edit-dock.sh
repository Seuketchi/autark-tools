# shellcheck shell=sh
# The dock's keyboard shortcut, by what a terminal is typed. While edit mode holds the keyboard the dock's request goes
# unanswered and is taken back, or the dock would take the keys when edit mode closes. A compositor that is only slow to
# answer is waited for.
before='printf "desktop = true\nlayout = [ { kind = \"battery\", size = \"small\", column = 0, row = 0 } ]\n" \
  >"$XDG_STATE_HOME/autark/widgets.toml"'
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

# typed TEXT: all that the terminal has been typed, its lines run together.
typed() {
  sleep 0.5
  got=$(tr -d '\n' <"$HOME/typed")
  [ "$got" = "$1" ] && return 0
  echo "the window was typed '$got', not '$1'"
  return 1
}

# The shortcut, as wayfire.ini has it, by its D-Bus name.
focus_dock() {
  gdbus call --session --dest org.autark.Dock --object-path /org/autark/Dock --method org.gtk.Actions.Activate \
    focus '[]' '{}' >/dev/null
}

# With nothing holding the keyboard the dock has it until Escape.
had() {
  clock session_run foot --app-id lk.typed sh -c 'cat >"$HOME/typed"' &&
    session_wait_view lk.typed 15 && sleep 1 &&
    focus_dock && sleep 1 && press KEY_A KEY_ESC KEY_B KEY_ENTER && typed b
}

# The compositor answers nothing for longer than the dock waits, then gives it the keys.
slow() {
  kill -STOP "$LK_WAYFIRE" || return 1
  focus_dock
  sent=$?
  sleep 1
  kill -CONT "$LK_WAYFIRE" && [ "$sent" = 0 ] && sleep 1 && press KEY_C KEY_ESC KEY_D KEY_ENTER && typed bd
}

held() {
  edit_widgets && focus_dock && sleep 1 && press KEY_ESC KEY_E KEY_ENTER && typed bde
}

after='had && echo "ok: the dock has the keys" && slow && echo "ok: slow compositor" && held && echo "ok: over edit mode"'

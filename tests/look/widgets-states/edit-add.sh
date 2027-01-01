# shellcheck shell=sh
# Edit mode by keyboard alone, with two widgets out: add, move, resize, remove, each checked in widgets.toml; then
# that the keyboard is a window's again after Escape (edit-keyboard has the other ways out). The shot is the gallery with one added and picked.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
weather = true
layout = [
  { kind = "clock", size = "large", column = 0, row = 0 },
  { kind = "battery", size = "medium", column = 0, row = 2 },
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

out() {
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ "$(grep -c 'kind = ' "$XDG_STATE_HOME/autark/widgets.toml")" = "$1" ] && return 0
    sleep 0.2
  done
  echo "not $1 widgets in:"
  cat "$XDG_STATE_HOME/autark/widgets.toml"
  return 1
}

back='<shift> KEY_TAB'

# The bottom row lies under the gallery, which steps down to its header: by itself for the picked widget, and by the
# header's button for the pointer to take one. Each is clicked where it is, then deleted.
bottom() {
  file=$XDG_STATE_HOME/autark/widgets.toml
  cp "$file" "$HOME/widgets.before" &&
    printf 'desktop = true\nlayout = [\n  { kind = "resources", size = "small", column = 3, row = 4 },\n  { kind = "battery", size = "small", column = 5, row = 4 },\n]\n' >"$file" && sleep 1 &&
    edit_widgets &&
    press KEY_TAB && wf click 684 876 && sleep 0.4 && press KEY_DELETE && out 1 &&
    # The keyboard is on its preview now, and the gallery is up again.
    wf click 1420 826 && sleep 0.6 && wf click 1052 876 && sleep 0.4 && press KEY_DELETE && out 0 &&
    # Held down no longer, with the keyboard on the previews: the battery's is clicked, then moved under the gallery,
    # which the button brings up over it for the clock's preview to be clicked.
    sleep 0.4 && wf click 868 938 && out 1 && sleep 0.6 &&
    press KEY_DOWN KEY_DOWN KEY_DOWN KEY_DOWN KEY_RIGHT KEY_RIGHT KEY_RIGHT &&
    wf click 1420 1046 && sleep 0.6 && wf click 500 938 && out 2 &&
    press KEY_ESC && sleep 1 &&
    cp "$HOME/widgets.before" "$file" && sleep 1
}

# A folder that takes no new file, as a full disk takes none: the choices stay on screen, each made to the one before,
# and the next one that can be written takes them all with it.
unsaved() {
  file=$XDG_STATE_HOME/autark/widgets.toml
  edit_widgets && cp "$file" "$HOME/widgets.before" && chmod 500 "${file%/*}" &&
    press KEY_TAB KEY_RIGHT KEY_TAB KEY_TAB KEY_TAB KEY_TAB KEY_RIGHT &&
    cmp -s "$file" "$HOME/widgets.before" &&
    chmod 700 "${file%/*}" &&
    press KEY_DOWN &&
    holds 'kind = "clock", size = "large", column = 1, row = 0' &&
    holds 'kind = "battery", size = "medium", column = 1, row = 3' &&
    # A choice still unsaved is tried once more as edit mode closes.
    chmod 500 "${file%/*}" && press KEY_LEFT && chmod 700 "${file%/*}" &&
    holds 'kind = "battery", size = "medium", column = 1, row = 3' &&
    press KEY_ESC && sleep 1 &&
    holds 'kind = "battery", size = "medium", column = 0, row = 3' &&
    cp "$HOME/widgets.before" "$file" && sleep 1
}

keys_only() {
  # A window that keeps what is typed into it, with the keyboard.
  clock session_run foot --app-id lk.typed sh -c 'cat >"$HOME/typed"' &&
    session_wait_view lk.typed 15 && sleep 1 &&
    edit_widgets &&
    press KEY_A &&
    # Back from the start: Done, Hide, the note, the resources, the weather.
    press "$back" "$back" "$back" "$back" "$back" KEY_ENTER &&
    holds 'kind = "weather", size = "small", column = 2, row = 0' && out 3 &&
    press KEY_RIGHT KEY_DOWN &&
    holds 'kind = "weather", size = "small", column = 3, row = 1' &&
    press KEY_TAB KEY_TAB KEY_ENTER &&
    holds 'kind = "weather", size = "medium", column = 3, row = 1' &&
    press "$back" "$back" KEY_DELETE && out 2 &&
    holds 'kind = "clock", size = "large", column = 0, row = 0' &&
    holds 'kind = "battery", size = "medium", column = 0, row = 2' &&
    # A second Delete takes nothing, and Enter puts the weather back.
    press KEY_DELETE && out 2 &&
    press KEY_ENTER && out 3 &&
    press KEY_ESC &&
    # Its layer takes the length of its fade to go.
    sleep 1 && ! wf view autark-widgets-edit >/dev/null 2>&1 &&
    press KEY_B KEY_ENTER &&
    sleep 1 &&
    [ "$(cat "$HOME/typed")" = b ] || { echo "the window was typed '$(cat "$HOME/typed")'"; return 1; }
}

after='bottom && echo "ok: bottom row" && unsaved && echo "ok: unsaved" && keys_only && kill "${LK_PIDS##* }" && edit_widgets && press KEY_TAB'

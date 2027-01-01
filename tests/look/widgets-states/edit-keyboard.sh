# shellcheck shell=sh
# Who has the keyboard: edit mode while it is open, whatever else opens, and a window again after every way out. Each
# is told by what a terminal is typed. The ways out: Escape, a widgets.toml that never answers (then Escape), a lock,
# a full-screen window, the screen going away, the daemon killed, and a pinned note that never answers (three ways, each then Escape).
before='mkdir -p "$HOME/Notes/.autark-notes" && echo "- [ ] milk" >"$HOME/Notes/pinned.md" &&
echo "pinned = [\"pinned.md\"]" >"$HOME/Notes/.autark-notes/state.toml"
cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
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

editing() {
  wf view autark-widgets-edit >/dev/null 2>&1
}

# closed: edit mode's layer has gone, which takes the length of its fade.
closed() {
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    editing || return 0
    sleep 0.3
  done
  echo "edit mode is still open"
  return 1
}

# typed TEXT [FILE]: all that the terminal writing FILE has been typed, its lines run together.
typed() {
  sleep 0.5
  got=$(tr -d '\n' <"$HOME/${2:-typed}")
  [ "$got" = "$1" ] && return 0
  echo "the window was typed '$got', not '$1'"
  return 1
}

# widgets COUNT: widgets.toml comes to have that many; it is written after the screen has the change.
widgets() {
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ "$(grep -c 'kind = ' "$XDG_STATE_HOME/autark/widgets.toml")" = "$1" ] && return 0
    sleep 0.2
  done
  echo "not $1 widgets (late: $(od -c "$HOME/late" 2>/dev/null | head -n 2)) in:"
  cat "$XDG_STATE_HOME/autark/widgets.toml"
  return 1
}

# Held: a bar popover dismissed, and a window opening, leave the keys with edit mode. A is pressed only while it is
# open, so no terminal may ever have it. Enter puts back the widget Delete took.
held() {
  clock session_run foot --app-id lk.typed sh -c 'cat >"$HOME/typed"' &&
    session_wait_view lk.typed 15 && sleep 1 &&
    edit_widgets &&
    press KEY_A KEY_TAB &&
    wf click 1722 15 && sleep 1 && press KEY_ESC &&
    press KEY_DELETE && widgets 1 &&
    clock session_run foot --app-id lk.late sh -c 'cat >"$HOME/late"' &&
    session_wait_view lk.late 15 && sleep 1 &&
    press KEY_A KEY_ENTER && widgets 2 &&
    press KEY_ESC && closed &&
    press KEY_B KEY_ENTER && typed b late &&
    kill "${LK_PIDS##* }" && sleep 1 &&
    press KEY_C KEY_ENTER && typed c
}

# A file that never answers holds neither the daemon nor the keyboard: the choices are read and written off the main
# loop.
unanswered() {
  file=$XDG_STATE_HOME/autark/widgets.toml
  edit_widgets &&
    cp "$file" "$file.aside" && rm "$file" && mkfifo "$file" && sleep 1 &&
    press KEY_TAB KEY_RIGHT KEY_ESC && closed &&
    press KEY_D KEY_ENTER && typed cd &&
    mv "$file" "$file.held" && cp "$file.aside" "$file" &&
    # Whoever still reads the old one is let go.
    timeout 2 sh -c ': >"$1"' sh "$file.held" && rm "$file.held" "$file.aside" && sleep 1
}

lock() {
  edit_widgets &&
    locked true && sleep 1 && closed &&
    locked false && sleep 1 && closed &&
    press KEY_E KEY_ENTER && typed cde
}

# The screen edit mode is on is switched off, with a second one there.
screen_gone() {
  ini=$XDG_RUNTIME_DIR/../wayfire.ini
  mode=$(grep '^mode = ' "$ini" | head -n 1)
  wf call wayfire/create-headless-output '{"width": 1280, "height": 800}' >/dev/null && sleep 2 &&
    edit_widgets &&
    sed -i 's/^mode = .*/mode = off/' "$ini" && sleep 3 && closed &&
    press KEY_G KEY_ENTER && typed cdeg &&
    sed -i "s/^mode = .*/$mode/" "$ini" && sleep 3
}

killed() {
  edit_widgets &&
    kill -9 "$notifyd" && sleep 1 && closed &&
    press KEY_H KEY_ENTER && typed cdegh &&
    notifyd_up && sleep 1
}

# A full-screen window covers edit mode, which nobody then sees: it closes, and the window has the keys.
covered() {
  edit_widgets &&
    clock session_run foot --fullscreen --app-id lk.full sh -c 'cat >"$HOME/full"' &&
    session_wait_view lk.full 15 && sleep 1 && closed &&
    press KEY_F KEY_ENTER && typed f full &&
    kill "${LK_PIDS##* }" && sleep 1
}

# noted SIZE: the note is out at SIZE, as a choice made in Settings would have it.
noted() {
  printf 'desktop = true\nlayout = [ { kind = "note", size = "%s", column = 0, row = 0 } ]\n' "$1" \
    >"$XDG_STATE_HOME/autark/widgets.toml" && sleep 1
}

# The pinned note stops answering: notes.toml, which says where the notes are, is a pipe from now.
note_hangs() {
  mkdir -p "$XDG_CONFIG_HOME/autark" && mkfifo "$XDG_CONFIG_HOME/autark/notes.toml"
}

# note_answers LETTER KEY: Escape gave the keys back while the note hung, so that the terminal is typed LETTER; the read
# that still waits is then let go.
note_answers() {
  pipe=$XDG_CONFIG_HOME/autark/notes.toml
  had=$(tr -d '\n' <"$HOME/typed")
  press KEY_ESC && closed && press "KEY_$2" KEY_ENTER && typed "$had$1" &&
    mv "$pipe" "$pipe.held" && timeout 2 sh -c ': >"$1"' sh "$pipe.held" && rm "$pipe.held" && sleep 1
}

stuck_at_escape() {
  noted small && edit_widgets && note_hangs && note_answers i I
}

stuck_at_a_change_of_the_note() {
  noted small && edit_widgets && note_hangs && touch "$HOME/Notes/pinned.md" && sleep 1 && note_answers j J
}

stuck_at_a_choice_from_elsewhere() {
  noted small && edit_widgets && note_hangs && noted medium && note_answers k K
}

after='held && echo "ok: held" && covered && echo "ok: full screen" && unanswered && echo "ok: unanswered" && lock && echo "ok: lock" &&
  screen_gone && echo "ok: screen gone" && killed && echo "ok: killed" &&
  stuck_at_escape && echo "ok: note, Escape" && stuck_at_a_change_of_the_note && echo "ok: note changed" &&
  stuck_at_a_choice_from_elsewhere && echo "ok: choice from elsewhere"'
